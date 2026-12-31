//! The organizations this computer belongs to, and which of them governs an agent.
//!
//! The Host may have been started for one (`--org`): that one governs every agent that is bound
//! to no other, as it always did. Beside it the owner joins others (`join.rs`). Each of those
//! governs the agents bound to it (`AgentRecord::org_id`) and nothing else: an agent that is
//! bound to none is the owner's own, and no joined organization's policy, tools or sign-in reach
//! it.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::artifacts::Shelf;
use super::lately::Lately;
use super::server::{Card, OrgRefusal, Server};
use super::settings::{self, Settings};
use super::{OrgState, PolicyBundle, artifacts, policy};
use crate::config::{EffectiveGateway, GatewayConfig, HostMode};

/// An access token is renewed this long before it ends.
const RENEW_BEFORE_MS: i64 = 60_000;
/// What a server says it can do is asked again after this long: it may have been updated.
const CARD_GOOD_FOR: Duration = Duration::from_secs(300);

/// A membership as it is kept: whose it is, whose key signs for the organization, and the
/// sign-in. Not `Debug`: it holds tokens.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Joined {
    pub org_id: String,
    #[serde(default)]
    pub org_name: String,
    /// The address joined, in its one spelling. An organization is known by its id and this.
    pub url: String,
    /// The key the organization signs with, as it was when it was joined. Another key is another
    /// organization, whatever it calls itself.
    pub org_public_key: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub role: String,
    pub joined_at_ms: i64,
    /// What this Host signs in with.
    pub host_token: String,
    /// What this Host is known by there, where that was said when it signed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// The member's own sign-in, for what a Host may not do: inviting somebody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSession>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DeviceSession {
    /// The device it is known by there, which takes this computer's sign-in with it when it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    orgs: BTreeMap<String, Joined>,
}

/// An organization this computer has joined.
pub(crate) struct Membership {
    joined: RwLock<Joined>,
    /// One renewal of the member's own sign-in at a time: its server takes the old one once.
    renewing: Mutex<()>,
    /// Its signed policy, as last verified.
    pub(crate) state: OrgState,
    /// It was left: what runs for it ends.
    left: AtomicBool,
    /// Why its policy could not be read when it was last asked for.
    pub(super) trouble: Mutex<Option<String>>,
    pub(super) policy_thread: OnceLock<std::thread::Thread>,
    /// What its server last said it can do, and when.
    card: Mutex<Option<(Instant, Card)>>,
    /// What the owner decides for themselves in it.
    pub(super) settings: RwLock<Settings>,
    /// What is known here of the artifacts there: where each one is, and never what it says.
    pub(super) shelf: Shelf,
    /// What was heard of it lately. Whoever waits for more is told when there is.
    pub(super) lately: watch::Sender<Lately>,
}

impl Membership {
    /// `heard` is how far its stream was read before.
    fn new(joined: Joined, state: OrgState, settings: Settings, heard: u64) -> Self {
        Self {
            joined: RwLock::new(joined),
            renewing: Mutex::default(),
            state,
            left: AtomicBool::new(false),
            trouble: Mutex::new(None),
            policy_thread: OnceLock::new(),
            card: Mutex::default(),
            settings: RwLock::new(settings),
            shelf: Shelf::default(),
            lately: watch::Sender::new(Lately::from(heard)),
        }
    }

    /// What its server can do. Blocks where that is to be asked.
    pub(crate) fn card(&self) -> Result<Card, OrgRefusal> {
        if let Some((asked, card)) = *held(&self.card)
            && asked.elapsed() < CARD_GOOD_FOR
        {
            return Ok(card);
        }
        let card = self.server().card()?;
        *held(&self.card) = Some((Instant::now(), card));
        Ok(card)
    }

    pub(crate) fn joined(&self) -> Joined {
        self.joined
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn org_id(&self) -> String {
        self.joined().org_id
    }

    /// The way to its server, signed in as this Host.
    pub(crate) fn server(&self) -> Server {
        let joined = self.joined();
        Server::new(&joined.url, &joined.host_token)
    }

    fn joined_as(&self, joined: Joined) {
        *self.joined.write().unwrap_or_else(PoisonError::into_inner) = joined;
    }

    pub(crate) fn has_left(&self) -> bool {
        self.left.load(Ordering::Acquire)
    }

    pub(crate) fn trouble(&self) -> Option<String> {
        held(&self.trouble).clone()
    }

    /// Asks for the policy now, and not when its next minute comes.
    pub(crate) fn look_now(&self) {
        if let Some(thread) = self.policy_thread.get() {
            thread.unpark();
        }
    }

    /// The gateway an agent of this organization is served by. The Host's own `[gateway]`, with
    /// the key in it, is never used for another's: this Host's sign-in is good for the
    /// organization's own address, and no key is sent anywhere else.
    fn gateway(&self) -> GatewayConfig {
        let joined = self.joined();
        // A policy that names no gateway means the organization's own server.
        let named = self
            .state
            .bundle()
            .and_then(|bundle| bundle.routing)
            .map(|routing| routing.gateway_url)
            .filter(|url| !url.trim().is_empty());
        let mut config = GatewayConfig::default();
        config.base_url.clone_from(&joined.url);
        if named.is_none_or(|url| same_origin(&url, &joined.url)) {
            config.set_api_key(joined.host_token);
        }
        config
    }
}

pub(super) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn same_origin(one: &str, other: &str) -> bool {
    match (url::Url::parse(one), url::Url::parse(other)) {
        (Ok(one), Ok(other)) => one.origin().is_tuple() && one.origin() == other.origin(),
        _ => false,
    }
}

/// Whether an organization's id is fit to name a folder and to stand in an address.
pub(crate) fn valid_org_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

/// What the Host was started with, where no organization an agent works for decides.
#[derive(Clone, Copy)]
pub(crate) struct HostsOwn<'a> {
    pub url: Option<&'a str>,
    pub gateway: &'a GatewayConfig,
}

impl<'a> HostsOwn<'a> {
    pub(crate) fn of(config: &'a crate::config::Config) -> Self {
        Self {
            url: config.org_url.as_deref(),
            gateway: &config.gateway,
        }
    }
}

/// What governs one agent: the organization it works for, or whatever governs the Host.
#[derive(Clone)]
pub(crate) struct Governing {
    state: OrgState,
    url: Option<String>,
    gateway: GatewayConfig,
    /// Set for an agent that is bound to an organization.
    bound: Option<Bound>,
}

#[derive(Clone)]
struct Bound {
    org_id: String,
    joined: bool,
    trouble: Option<String>,
}

impl Governing {
    pub(crate) fn bundle(&self) -> Option<PolicyBundle> {
        self.state.bundle()
    }

    pub(crate) fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub(crate) fn routing(&self) -> EffectiveGateway {
        self.state.gateway(&self.gateway)
    }

    pub(crate) fn routing_for(&self, bundle: Option<&PolicyBundle>) -> EffectiveGateway {
        self.state.gateway_for_bundle(&self.gateway, bundle)
    }

    pub(crate) fn state(&self) -> &OrgState {
        &self.state
    }

    pub(crate) fn gateway(&self) -> &GatewayConfig {
        &self.gateway
    }

    /// Whether an organization decides which tools an agent's turns are started with.
    pub(crate) fn mcp_active(&self) -> bool {
        self.bound.is_some()
            || self.url.is_some()
            || self.state.bundle().is_some()
            || self.routing().host_mode == HostMode::Managed
    }

    /// Why no turn of an agent with this tool is started now: the policy it works under is not
    /// known here, or lets it run on its organization's own model profiles alone.
    pub(crate) fn forbids(&self, backend: &str) -> Option<String> {
        let unready = self.unready().map(|why| why.to_string());
        unready.or_else(|| {
            let own_tool = backend != clarp_backend::gateway::ID;
            (own_tool && self.routing().profiles_only())
                .then(|| "managed_profile_required".to_string())
        })
    }

    /// Why no turn of the agent runs now, where its organization's policy is not known here. An
    /// agent that works for an organization works under its rules or not at all.
    pub(crate) fn unready(&self) -> Option<OrgRefusal> {
        let bound = self.bound.as_ref()?;
        if !self.state.still_verified(None) {
            return None;
        }
        let org = &bound.org_id;
        if !bound.joined {
            let why = format!(
                "This agent works for the organization {org}, and this computer does not belong \
                 to it. Join it again, or have the agent work for you alone: pod-admin org unbind."
            );
            return Some(OrgRefusal::new(403, "org_not_joined", why));
        }
        let why = bound
            .trouble
            .as_deref()
            .unwrap_or("it has not been read yet");
        let why = format!(
            "This agent works for the organization {org}, whose signed policy this computer does \
             not have: {why}."
        );
        Some(OrgRefusal::new(403, "org_policy_unverified", why))
    }
}

/// The organizations this computer belongs to.
#[derive(Clone, Default)]
pub struct Orgs(Arc<Inner>);

#[derive(Default)]
struct Inner {
    host: OrgState,
    /// The way to the organization the Host was started for, once its policy was read.
    started_for: OnceLock<Arc<Membership>>,
    joined: RwLock<BTreeMap<String, Arc<Membership>>>,
    /// Where memberships are kept. Not set: in memory alone.
    dir: OnceLock<PathBuf>,
    /// One change of the memberships and of their file at a time. No server is asked while it is
    /// held: all of them would wait for the slowest.
    writing: Mutex<()>,
    /// The rooms this computer's agents sit in, as they are followed now.
    rooms: super::rooms::Bridge,
    /// The artifacts of this computer that an organization has too.
    desk: super::artifacts::Desk,
    /// Those whose server is listened to.
    listeners: super::listener::Listeners,
    /// What this computer's agents follow, as it is looked at now.
    follows: super::follow::Follows,
    /// The tries of the shield that are told in parts.
    tries: super::shield::Tries,
}

impl Orgs {
    pub fn new() -> Self {
        Self::default()
    }

    /// The organization the Host was started for, or none.
    pub fn host(&self) -> &OrgState {
        &self.0.host
    }

    /// The rooms this computer's agents sit in.
    pub(crate) fn rooms(&self) -> &super::rooms::Bridge {
        &self.0.rooms
    }

    /// The artifacts of this computer that an organization has too.
    pub(crate) fn desk(&self) -> &super::artifacts::Desk {
        &self.0.desk
    }

    /// Those whose server is listened to.
    pub(super) fn listeners(&self) -> &super::listener::Listeners {
        &self.0.listeners
    }

    /// What this computer's agents follow.
    pub(super) fn follows(&self) -> &super::follow::Follows {
        &self.0.follows
    }

    /// The tries of the shield that are told in parts.
    pub(super) fn tries(&self) -> &super::shield::Tries {
        &self.0.tries
    }

    /// Grows whenever the policy of any of them changes, or one is joined or left.
    pub(crate) fn generation(&self) -> u64 {
        self.0.host.generation()
    }

    /// Reads the memberships kept in the Host's data, and what policy of each was last verified.
    /// A damaged file is set aside: the Host starts without it, and an agent that works for an
    /// organization runs no turn until that one is joined again.
    pub fn open(&self, data_dir: &Path) -> io::Result<()> {
        let dir = data_dir.join("orgs");
        crate::crash_hook::ensure_private_dir(&dir)?;
        self.0.dir.get_or_init(|| dir.clone());
        let path = dir.join(MEMBERSHIPS);
        let file = match fs::read(&path).map(|bytes| serde_json::from_slice::<File>(&bytes)) {
            Ok(Ok(file)) => file,
            Ok(Err(why)) => {
                fs::rename(&path, dir.join(format!("{MEMBERSHIPS}.unreadable")))?;
                // Where it is damaged, and not its own words: those can quote a sign-in.
                eprintln!(
                    "clarp-host: the kept memberships of organizations cannot be read (line {}, \
                     column {}): they are set aside as {MEMBERSHIPS}.unreadable",
                    why.line(),
                    why.column()
                );
                File::default()
            }
            Err(why) if why.kind() == io::ErrorKind::NotFound => File::default(),
            Err(why) => return Err(why),
        };
        for (org_id, joined) in file.orgs {
            if org_id != joined.org_id || !valid_org_id(&org_id) {
                eprintln!("clarp-host: a kept membership is not named as it says; it is left out");
                continue;
            }
            let member = self.membership(joined);
            self.write().insert(org_id, member.clone());
            self.watch_policy(member);
        }
        Ok(())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<Membership>>> {
        self.0
            .joined
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn members(&self) -> Vec<Arc<Membership>> {
        let joined = self.0.joined.read().unwrap_or_else(PoisonError::into_inner);
        joined.values().cloned().collect()
    }

    pub(crate) fn member(&self, org_id: &str) -> Option<Arc<Membership>> {
        let joined = self.0.joined.read().unwrap_or_else(PoisonError::into_inner);
        joined.get(org_id).cloned()
    }

    /// The organization the Host was started for is this one: its policy was read with this
    /// sign-in. It is no membership that is kept: it goes with how the Host is started.
    pub(super) fn started_for(&self, joined: Joined) {
        if self.0.started_for.get().is_some() {
            return;
        }
        let (org_id, settings) = (joined.org_id.clone(), self.settings_of(&joined.org_id));
        let heard = self.heard_of(&org_id);
        let member = Membership::new(joined, self.0.host.clone(), settings, heard);
        if self.0.started_for.set(Arc::new(member)).is_ok() {
            self.0.listeners.reached(&org_id);
        }
    }

    /// The way to an organization this computer belongs to: one it joined, or the one the Host
    /// was started for while that one's policy is in force.
    pub(crate) fn reach(&self, org_id: &str) -> Option<Arc<Membership>> {
        self.member(org_id).or_else(|| {
            let own = self.0.started_for.get()?;
            (self.0.host.org_id().as_deref() == Some(org_id)).then(|| own.clone())
        })
    }

    /// Every organization this computer belongs to, the one the Host was started for first.
    pub(crate) fn all(&self) -> Vec<Arc<Membership>> {
        let own = self.0.host.org_id().and_then(|org_id| self.reach(&org_id));
        let mut all: Vec<_> = own.into_iter().collect();
        for member in self.members() {
            if !all.iter().any(|known| known.org_id() == member.org_id()) {
                all.push(member);
            }
        }
        all
    }

    /// Whether an agent bound to `of`, or to none, works for this organization. One that is bound
    /// to none works for the one the Host was started for.
    pub(crate) fn works_for(&self, of: Option<&str>, org_id: &str) -> bool {
        match of {
            Some(of) => of == org_id,
            None => self.0.host.org_id().as_deref() == Some(org_id),
        }
    }

    /// Whether the policy of any of them is known here.
    pub(crate) fn any_verified(&self) -> bool {
        let known = |state: &OrgState| !state.still_verified(None);
        known(&self.0.host) || self.members().iter().any(|member| known(&member.state))
    }

    /// Whether this computer belongs to it: joined, or started for it.
    pub(crate) fn knows(&self, org_id: &str) -> bool {
        self.member(org_id).is_some() || self.0.host.org_id().as_deref() == Some(org_id)
    }

    /// A folder of this organization's in the Host's data.
    pub(crate) fn folder(&self, org_id: &str) -> Option<PathBuf> {
        let dir = self.0.dir.get()?;
        valid_org_id(org_id).then(|| dir.join(org_id))
    }

    /// What governs an agent bound to this organization, or to none.
    pub(crate) fn governing(&self, org_id: Option<&str>, own: HostsOwn<'_>) -> Governing {
        let hosts = || Governing {
            state: self.0.host.clone(),
            url: own.url.map(str::to_string),
            gateway: own.gateway.clone(),
            bound: None,
        };
        let Some(org_id) = org_id else {
            return hosts();
        };
        let bound = |joined: bool, trouble: Option<String>| {
            Some(Bound {
                org_id: org_id.to_string(),
                joined,
                trouble,
            })
        };
        if let Some(member) = self.member(org_id) {
            return Governing {
                state: member.state.clone(),
                url: Some(member.joined().url),
                gateway: member.gateway(),
                bound: bound(true, member.trouble()),
            };
        }
        if self.0.host.org_id().as_deref() == Some(org_id) {
            return Governing {
                bound: bound(true, None),
                ..hosts()
            };
        }
        let state = OrgState::new();
        state.require_bundle();
        Governing {
            state,
            url: None,
            gateway: GatewayConfig::default(),
            bound: bound(false, None),
        }
    }

    fn membership(&self, joined: Joined) -> Arc<Membership> {
        let state = self.0.host.beside();
        state.require_bundle();
        let settings = self.settings_of(&joined.org_id);
        let heard = self.heard_of(&joined.org_id);
        Arc::new(Membership::new(joined, state, settings, heard))
    }

    /// How far an organization's stream was read before.
    fn heard_of(&self, org_id: &str) -> u64 {
        let folder = self.folder(org_id);
        folder.map_or(0, |folder| super::listener::heard_before(&folder))
    }

    fn settings_of(&self, org_id: &str) -> Settings {
        let folder = self.folder(org_id);
        folder.map_or_else(Settings::default, |folder| settings::read(&folder))
    }

    /// Whether an organization that calls itself this may be joined. An id that is taken by
    /// another address or another key is refused: agents are bound by the id alone, so whoever
    /// could take it over would be given what they say.
    pub(crate) fn may_join(&self, org_id: &str, url: &str, key: &str) -> Result<(), OrgRefusal> {
        let known = match self.reach(org_id) {
            Some(member) => member.joined(),
            None => return Ok(()),
        };
        if known.url == url && clarp_org::same_org_key(&known.org_public_key, key) {
            return Ok(());
        }
        let why = format!(
            "This computer belongs to an organization {org_id} at {} already, and this one is at \
             {url} or signs with another key. Leave the first one to join it.",
            known.url
        );
        Err(OrgRefusal::new(409, "org_id_taken", why))
    }

    /// Joins an organization, or renews the sign-in to one that is joined.
    pub(crate) fn add(&self, mut joined: Joined) -> Result<Arc<Membership>, OrgRefusal> {
        let one = held(&self.0.writing);
        self.may_join(&joined.org_id, &joined.url, &joined.org_public_key)?;
        let before = self.member(&joined.org_id);
        if let Some(before) = &before {
            let known = before.joined();
            // A new sign-in of the Host's alone does not take the member's away.
            if joined.device.is_none() && known.user_id == joined.user_id {
                joined.device = known.device;
            }
            if joined.host_id.is_none() && known.host_token == joined.host_token {
                joined.host_id = known.host_id;
            }
        }
        let org_id = joined.org_id.clone();
        self.keep(&one, |file| {
            file.orgs.insert(org_id.clone(), joined.clone());
        })?;
        if let Some(before) = before {
            before.joined_as(joined);
            before.look_now();
            self.0.listeners.reached(&org_id);
            return Ok(before);
        }
        let member = self.membership(joined);
        self.write().insert(org_id.clone(), member.clone());
        drop(one);
        self.watch_policy(member.clone());
        self.0.listeners.reached(&org_id);
        Ok(member)
    }

    /// Leaves an organization: its sign-in, its policy and what others there made are gone from
    /// this computer.
    pub(crate) fn remove(&self, org_id: &str) -> Result<Option<Arc<Membership>>, OrgRefusal> {
        let one = held(&self.0.writing);
        let Some(member) = self.member(org_id) else {
            return Ok(None);
        };
        self.keep(&one, |file| {
            file.orgs.remove(org_id);
        })?;
        member.left.store(true, Ordering::Release);
        self.write().remove(org_id);
        drop(one);
        member.state.clear();
        member.look_now();
        // Whoever waits for something of it waits no more.
        member.lately.send_modify(|lately| lately.is_open(false));
        if let Some(folder) = self.folder(org_id) {
            let _ = fs::remove_file(folder.join(policy::KEPT));
            settings::forget(&folder);
            // What others there wrote was here for as long as this computer belonged to it.
            artifacts::forget(&folder);
            super::listener::forget(&folder);
        }
        Ok(Some(member))
    }

    /// The way to an organization's server signed in as the member and not as the Host, with a
    /// sign-in that is still good. The new one is kept before it is used: the server takes the
    /// old one once. Only who needs this same sign-in waits while the server makes it.
    pub(crate) fn device(&self, member: &Membership) -> Result<Server, OrgRefusal> {
        let _one = held(&member.renewing);
        let joined = member.joined();
        let device = joined.device.ok_or_else(no_member_sign_in)?;
        if device.expires_at_ms - now_ms() > RENEW_BEFORE_MS {
            return Ok(Server::new(&joined.url, &device.access_token));
        }
        let asked = DeviceSession::renews(&device.refresh_token);
        let answer = Server::new(&joined.url, "").post("/v1/auth/refresh", &asked);
        let renewed = answer.and_then(|answer| {
            let renewed = DeviceSession::read(&answer);
            let mut renewed = renewed.ok_or_else(|| OrgRefusal::unreadable(&joined.url))?;
            renewed.device_id = renewed.device_id.or(device.device_id);
            Ok(renewed)
        });
        let now = self.renewed(member, &device.refresh_token, renewed)?;
        Ok(Server::new(&joined.url, &now.access_token))
    }

    /// Keeps the sign-in a server made in exchange for `old`, and answers the one that counts:
    /// where the organization was joined anew meanwhile that is the one it was joined with, also
    /// where the server no longer took the old one, and where it was left there is none.
    fn renewed(
        &self,
        member: &Membership,
        old: &str,
        renewed: Result<DeviceSession, OrgRefusal>,
    ) -> Result<DeviceSession, OrgRefusal> {
        let one = held(&self.0.writing);
        let mut joined = member.joined();
        if member.has_left() {
            return Err(OrgRefusal::not_joined(&joined.org_id));
        }
        let now = joined.device.take().ok_or_else(no_member_sign_in)?;
        if now.refresh_token != old {
            return Ok(now);
        }
        let renewed = renewed?;
        joined.device = Some(renewed.clone());
        self.keep(&one, |file| {
            file.orgs.insert(joined.org_id.clone(), joined.clone());
        })?;
        member.joined_as(joined);
        Ok(renewed)
    }

    /// Takes down what the owner is called in an organization, and is there, as its server tells
    /// of them. For the one the Host was started for it is known until the Host ends.
    pub(super) fn is_called(&self, member: &Membership, me: &Value) -> Result<(), OrgRefusal> {
        let one = held(&self.0.writing);
        let mut joined = member.joined();
        if member.has_left() || me["user_id"].as_str() != Some(&joined.user_id) {
            return Ok(());
        }
        let known = (joined.display_name.clone(), joined.role.clone());
        for (now, key) in [
            (&mut joined.display_name, "display_name"),
            (&mut joined.role, "role"),
        ] {
            if let Some(said) = me[key].as_str() {
                said.clone_into(now);
            }
        }
        if known == (joined.display_name.clone(), joined.role.clone()) {
            return Ok(());
        }
        if self.member(&joined.org_id).is_some() {
            self.keep(&one, |file| {
                file.orgs.insert(joined.org_id.clone(), joined.clone());
            })?;
        }
        member.joined_as(joined);
        Ok(())
    }

    /// Writes the file of the memberships with this change in it. Whoever asks for it holds
    /// [`Inner::writing`], and until what is known here is changed too.
    fn keep(
        &self,
        _one: &MutexGuard<'_, ()>,
        change: impl FnOnce(&mut File),
    ) -> Result<(), OrgRefusal> {
        let mut file = File {
            orgs: self
                .members()
                .iter()
                .map(|member| member.joined())
                .map(|joined| (joined.org_id.clone(), joined))
                .collect(),
        };
        change(&mut file);
        let Some(dir) = self.0.dir.get() else {
            return Ok(());
        };
        serde_json::to_vec_pretty(&file)
            .map_err(io::Error::other)
            .and_then(|bytes| write_private(&dir.join(MEMBERSHIPS), &bytes))
            .map_err(|why| {
                let why = format!("The membership could not be kept: {why}");
                OrgRefusal::new(503, "not_kept", why)
            })
    }

    /// Has its policy read from now on, until it is left.
    fn watch_policy(&self, member: Arc<Membership>) {
        let folder = self.folder(&member.org_id());
        policy::watch(member, folder.map(|folder| folder.join(policy::KEPT)));
    }
}

const MEMBERSHIPS: &str = "memberships.json";

pub(super) fn no_member_sign_in() -> OrgRefusal {
    OrgRefusal::new(
        409,
        "no_member_sign_in",
        "This computer signs in to the organization as a Host alone, which may not do this. Join \
         it with an invitation to do it from here.",
    )
}

/// What a member's sign-in says it is on. Their chats with one other person are shown in an app,
/// and not to a computer that signs in as they do.
pub(super) const DEVICE_KIND: &str = "host";

impl DeviceSession {
    /// What is asked to have a sign-in renewed.
    pub(super) fn renews(refresh_token: &str) -> Value {
        json!({ "refresh_token": refresh_token, "device_kind": DEVICE_KIND })
    }

    /// A member's sign-in out of what the server answered to a join or a renewal.
    pub(crate) fn read(answer: &Value) -> Option<Self> {
        let text = |key: &str| {
            answer[key]
                .as_str()
                .map(str::trim)
                .filter(|text| crate::peers::valid_token(text))
                .map(str::to_string)
        };
        let seconds = answer["expires_in"].as_i64().unwrap_or(3_600).max(0);
        let device_id = answer["device_id"].as_str().map(str::to_string);
        Some(Self {
            device_id: device_id.filter(|id| !id.is_empty()),
            access_token: text("access_token")?,
            refresh_token: text("refresh_token")?,
            expires_at_ms: now_ms().saturating_add(seconds.saturating_mul(1_000)),
        })
    }
}

/// Writes a file only the Host's own user reads, whole or not at all.
pub(super) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let next = dir.join(format!(".{}.next", crate::ids::hex(8)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&next)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&next, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&next);
    }
    written
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
