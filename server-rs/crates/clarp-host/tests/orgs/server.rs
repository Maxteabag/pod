//! A stand-in for an organization's server, on a port of this computer's loopback. It answers what
//! the real one answers, with nobody real in it. It keeps everything it is sent, so that a test
//! can see what left a computer.
#![allow(dead_code)]

#[path = "server_artifacts.rs"]
mod artifacts;
#[path = "server_chats.rs"]
mod chats;
#[path = "server_routes.rs"]
mod routes;
#[path = "server_sharing.rs"]
mod sharing;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

pub use artifacts::Broken;

pub struct OrgServer {
    pub org_id: String,
    pub url: String,
    world: Arc<World>,
    runtime: Option<tokio::runtime::Runtime>,
}

struct World {
    state: Mutex<State>,
    /// Counts what the streams have to look at again for.
    news: watch::Sender<u64>,
}

/// Somebody who belongs to the organization.
#[derive(Clone)]
struct Person {
    id: String,
    name: String,
    email: String,
    role: String,
    groups: Vec<String>,
    /// What they say of themselves.
    bio: String,
    /// The picture the others see of them: what it is called, and the bytes it was brought as.
    picture: Option<(String, Vec<u8>)>,
    /// Counts the changes of what they are called and say of themselves.
    profile: u64,
}

#[derive(Clone)]
struct Invitation {
    person: Person,
    rooms: Vec<String>,
}

/// A computer or an app that somebody signed in on.
#[derive(Clone)]
struct SignIn {
    person: String,
    device: String,
    /// What a Host is known by.
    host_id: Option<String>,
}

#[derive(Default)]
struct Room {
    name: String,
    kind: String,
    group: Option<String>,
    max_hops: u64,
    stopped: bool,
    members: BTreeSet<String>,
    guests: BTreeSet<String>,
}

/// What a room's streams are told.
#[derive(Clone)]
struct Told {
    room: String,
    name: &'static str,
    id: u64,
    data: Value,
}

struct State {
    org_id: String,
    name: String,
    key: Ed25519KeyPair,
    people: BTreeMap<String, Person>,
    invitations: HashMap<String, Invitation>,
    access: HashMap<String, SignIn>,
    refresh: HashMap<String, SignIn>,
    /// Computers that ask to be a Host: their user code, and who approved them.
    asking: HashMap<String, (String, Option<SignIn>)>,
    hosts: HashMap<String, SignIn>,
    /// The sign-ins that were good once and were taken back.
    taken_back: BTreeSet<String>,
    /// Those whose sign-ins are not taken for now, and why not.
    turned_away: BTreeMap<String, String>,
    /// What the Host of each person is known by. It is the last one they signed in.
    host_ids: BTreeMap<String, String>,
    /// Signing out a device leaves those in that were approved on it.
    leaves_hosts_in: bool,
    policy: Map<String, Value>,
    rooms: BTreeMap<String, Room>,
    log: Vec<Told>,
    seq: u64,
    /// The messages that their senders gave a name, by the room, the sender and that name.
    named: HashMap<[String; 4], Value>,
    artifacts: BTreeMap<String, artifacts::Kept>,
    /// Those that were removed, with whose they were.
    gone: BTreeMap<String, String>,
    media: BTreeMap<String, artifacts::File>,
    /// The agents in the chats between two people, by the chat.
    seats: BTreeMap<String, Vec<chats::Seat>>,
    /// The agents that wait to be let into one, by the chat.
    asked: BTreeMap<String, Vec<chats::Seat>>,
    /// The places that were asked for and are nobody's any more, with their chat and how that came:
    /// `declined` or `removed`.
    ended: Vec<(String, chats::Seat, &'static str)>,
    calls: BTreeMap<String, chats::Call>,
    /// Files whose answers go wrong.
    broken: BTreeMap<String, Broken>,
    /// The largest file it takes, in bytes.
    media_most: u64,
    /// How much somebody says of themselves, in characters, where it says so at all.
    bio_most: Option<u64>,
    /// What the organization's own stream tells.
    told: Vec<artifacts::OrgTold>,
    /// From where that stream was asked for, each time.
    listened: Vec<Option<u64>>,
    received: Vec<Received>,
    away: bool,
    /// Something stands in front of it, and answers for it while it is away.
    fronted: bool,
    /// The address whose requests wait until they are let through, for one method or for all.
    held: Option<String>,
    /// The next request like this is carried out, and its answer never comes.
    lost: Option<String>,
    /// What is held from then on.
    then_held: Option<String>,
    /// It is away from then on.
    then_away: bool,
    /// The Hosts that do not reach it, by their ids.
    shut_to: BTreeSet<String>,
    /// It is from before a room could be read from its end.
    older: bool,
    /// So many rows stand on a page of a list, where more than that are asked for.
    page_most: usize,
    /// It tells of no version of an artifact before this one, only that there are some.
    versions_from: u64,
    /// It is from before a list could be read in parts.
    before_pages: bool,
    /// It is from before artifacts were shared by reference.
    before_refs: bool,
    /// It is from before a computer gave what it sends a name.
    before_names: bool,
    /// It is from before an administrator could look at somebody's computers.
    before_computers: bool,
    /// Somebody's computers, each by its id and its name.
    computers: BTreeMap<String, Vec<(String, String)>>,
    /// What was made of each name, by whose it is.
    artifact_names: BTreeMap<(String, bool, String), String>,
    /// It is from before two people had a chat of their own.
    before_chats: bool,
    /// It is from before anybody could look for the people there.
    before_people: bool,
    /// It is from before it told anybody that an agent is at work.
    before_signs: bool,
    /// Calls were not recorded yet.
    before_recordings: bool,
    /// What an agent does for its owner was not told apart yet.
    before_acts: bool,
    /// That an agent is at work, or has ended, as its Host said it: by the seat.
    signs: Vec<(String, Value)>,
    /// Whoever is asked for an agent says yes at once.
    yes_at_once: bool,
    /// It is from before a Host was told of a no.
    before_answers: bool,
    /// It hands no place in a chat over to another Host.
    before_moves: bool,
    /// The Hosts that the organization runs itself, by what they are known by.
    runs: BTreeSet<String>,
    /// The places that ended where their agent went to one of those, each with the one that is asked
    /// for in its stead.
    instead: BTreeMap<String, String>,
    /// Grows when every open stream is to end.
    cut: u64,
}

/// One request, as it came.
#[derive(Clone, Debug)]
pub struct Received {
    pub method: String,
    pub path: String,
    /// Who was signed in, where anybody was.
    pub by: String,
    pub body: String,
    /// The agent that did it for them, and on whose word.
    pub agent: Option<String>,
    pub turn: Option<String>,
}

/// Why something was not done, as the real server words it.
struct Refused(StatusCode, Value);

fn refused(status: u16, code: &str) -> Refused {
    let status = StatusCode::from_u16(status).unwrap();
    let message = format!("refused: {code}");
    Refused(status, json!({ "error": code, "message": message }))
}

fn random(prefix: &str) -> String {
    let mut bytes = [0; 16];
    SystemRandom::new().fill(&mut bytes).unwrap();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}{hex}")
}

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    i64::try_from(since.unwrap().as_millis()).unwrap()
}

/// The JSON that is signed: compact, with the keys of every object in order.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let sorted: BTreeMap<&String, &Value> = fields.iter().collect();
            let fields = sorted
                .into_iter()
                .map(|(key, value)| format!("{}:{}", Value::String(key.clone()), canonical(value)));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

fn base64(bytes: &[u8]) -> String {
    clarp_org::encode_base64(bytes)
}

/// What somebody says in a room.
#[derive(Default)]
pub struct Says<'a> {
    pub person: &'a str,
    /// The name of their agent, where that writes and not they themselves.
    pub agent: Option<&'a str>,
    pub body: &'a str,
    pub mentions: &'a [&'a str],
    pub hop_count: u64,
}

impl<'a> Says<'a> {
    fn by(&self) -> artifacts::By<'a> {
        artifacts::By::of(self.person, self.agent.is_some())
    }
}

impl OrgServer {
    /// An organization with its owner, `usr-owner`, and nobody else in it.
    pub fn start(org_id: &str) -> Self {
        let random = SystemRandom::new();
        let key = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
        let state = State {
            org_id: org_id.to_owned(),
            name: org_id.replace("org-", "Organization "),
            key: Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap(),
            people: BTreeMap::new(),
            invitations: HashMap::new(),
            access: HashMap::new(),
            refresh: HashMap::new(),
            asking: HashMap::new(),
            hosts: HashMap::new(),
            taken_back: BTreeSet::new(),
            turned_away: BTreeMap::new(),
            host_ids: BTreeMap::new(),
            leaves_hosts_in: false,
            policy: first_policy(org_id),
            rooms: BTreeMap::new(),
            log: Vec::new(),
            seq: 0,
            named: HashMap::new(),
            artifacts: BTreeMap::new(),
            gone: BTreeMap::new(),
            media: BTreeMap::new(),
            seats: BTreeMap::new(),
            asked: BTreeMap::new(),
            ended: Vec::new(),
            calls: BTreeMap::new(),
            broken: BTreeMap::new(),
            media_most: 75 * 1024 * 1024,
            bio_most: None,
            told: Vec::new(),
            listened: Vec::new(),
            received: Vec::new(),
            away: false,
            fronted: false,
            held: None,
            lost: None,
            then_held: None,
            then_away: false,
            shut_to: BTreeSet::new(),
            older: false,
            page_most: 200,
            versions_from: 0,
            before_pages: false,
            before_refs: false,
            before_names: false,
            before_computers: false,
            computers: BTreeMap::new(),
            artifact_names: BTreeMap::new(),
            before_chats: false,
            before_people: false,
            before_signs: false,
            before_recordings: false,
            before_acts: false,
            signs: Vec::new(),
            yes_at_once: false,
            before_answers: false,
            before_moves: false,
            runs: BTreeSet::new(),
            instead: BTreeMap::new(),
            cut: 0,
        };
        let world = Arc::new(World {
            state: Mutex::new(state),
            news: watch::channel(0).0,
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = routes::served(world.clone());
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, served).await.unwrap();
        });
        let server = Self {
            org_id: org_id.to_owned(),
            url,
            world,
            runtime: Some(runtime),
        };
        server.person("owner", "owner");
        server
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.world.state()
    }

    fn told(&self) {
        self.world.told();
    }

    // ---- who belongs to it -----------------------------------------------------------------------

    /// Has somebody belong to it: `alice` is `usr-alice`, and is called Alice.
    pub fn person(&self, who: &str, role: &str) -> String {
        let person = named(who, role, &[]);
        let id = person.id.clone();
        self.state().people.insert(id.clone(), person);
        id
    }

    /// What the organization is called from now on.
    pub fn goes_by_name(&self, name: &str) {
        name.clone_into(&mut self.state().name);
    }

    /// Has this person go by another name, as anybody may.
    pub fn called(&self, person: &str, name: &str) {
        let mut state = self.state();
        name.clone_into(&mut state.people.get_mut(person).unwrap().name);
        state.profile_changed(person);
        drop(state);
        self.told();
    }

    pub fn in_group(&self, person: &str, group: &str) {
        let mut state = self.state();
        let person = state.people.get_mut(person).unwrap();
        person.groups.push(group.to_owned());
    }

    /// A sign-in of this person's that can be renewed: what joins a computer of theirs.
    pub fn sign_in(&self, person: &str) -> String {
        let session = self.state().session(person);
        session["refresh_token"].as_str().unwrap().to_owned()
    }

    /// Takes back every sign-in of this person's.
    pub fn sign_out(&self, person: &str) {
        self.state().takes_back(|who| who.person == person);
    }

    /// Signing out a device leaves the computers in from now on that were approved on it.
    pub fn leaves_hosts_in(&self) {
        self.state().leaves_hosts_in = true;
    }

    /// Takes no sign-in of this person's for now, and says this for a reason; without one it takes
    /// them again.
    pub fn turns_away(&self, person: &str, why: Option<&str>) {
        let mut state = self.state();
        match why {
            Some(why) => state.turned_away.insert(person.to_owned(), why.to_owned()),
            None => state.turned_away.remove(person),
        };
    }

    /// Has it know nothing of any sign-in of this person's, as one does that was set up anew.
    pub fn never_signed_in(&self, person: &str) {
        let mut state = self.state();
        state.takes_back(|who| who.person == person);
        state.taken_back.clear();
    }

    /// An invitation's link, for somebody who does not belong to it yet.
    pub fn invitation(&self, who: &str, rooms: &[&str]) -> String {
        let mut state = self.state();
        let rooms = rooms.iter().map(ToString::to_string).collect();
        let person = named(who, "member", &[]);
        let made = state.invited(Invitation { person, rooms });
        format!("{}&url={}", made["join_url"].as_str().unwrap(), self.url)
    }

    // ---- its policy --------------------------------------------------------------------------------

    /// Changes the policy, which is a new revision then.
    pub fn policy(&self, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut state = self.state();
        change(&mut state.policy);
        let revision = state.policy["revision"].as_u64().unwrap() + 1;
        state.policy.insert("revision".to_owned(), json!(revision));
    }

    pub fn revision(&self) -> u64 {
        self.state().policy["revision"].as_u64().unwrap()
    }

    // ---- its rooms ---------------------------------------------------------------------------------

    /// Opens a room for these people.
    pub fn room(&self, room_id: &str, members: &[&str], guests: &[&str]) {
        let many = |people: &[&str]| people.iter().map(ToString::to_string).collect();
        let room = Room {
            name: room_id.replace("room-", ""),
            kind: "group".to_owned(),
            max_hops: 2,
            members: many(members),
            guests: many(guests),
            ..Room::default()
        };
        self.state().rooms.insert(room_id.to_owned(), room);
    }

    /// Has somebody say something in a room, and answers the message.
    pub fn say(&self, room_id: &str, says: Says<'_>) -> Value {
        let said = json!({
            "body": says.body,
            "from_agent": says.agent,
            "mentions": says.mentions,
            "hop_count": says.hop_count,
        });
        let message = self.state().take(says.by(), room_id, &said);
        self.told();
        message.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// The same, with something in it changed after it was signed.
    pub fn forge(&self, room_id: &str, says: Says<'_>, change: impl FnOnce(&mut Value)) -> Value {
        let mut message = self.message_of(room_id, says);
        change(&mut message);
        self.hand_on(room_id, message.clone());
        message
    }

    /// The same, signed with a key that is not the organization's.
    pub fn impersonate(&self, room_id: &str, says: Says<'_>) -> Value {
        let mut message = self.message_of(room_id, says);
        let fields = message.as_object_mut().unwrap();
        fields.remove("org_signature");
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
        let signature = base64(key.sign(canonical(&message).as_bytes()).as_ref());
        message["org_signature"] = json!(signature);
        self.hand_on(room_id, message.clone());
        message
    }

    fn message_of(&self, room_id: &str, says: Says<'_>) -> Value {
        let mut state = self.state();
        let said = json!({
            "body": says.body, "from_agent": says.agent, "mentions": says.mentions,
            "hop_count": says.hop_count,
        });
        let message = state.take(says.by(), room_id, &said);
        // It is handed on once it is changed, and not as it was.
        state.log.pop();
        state.told.pop();
        message.unwrap_or_else(|why| panic!("{}", why.1))
    }

    fn hand_on(&self, room_id: &str, message: Value) {
        let told = Told {
            room: room_id.to_owned(),
            name: "message",
            id: message["seq"].as_u64().unwrap(),
            data: message,
        };
        self.state().log.push(told);
        self.told();
    }

    /// What was said in a room, the oldest first.
    pub fn messages(&self, room_id: &str) -> Vec<Value> {
        self.state().messages(room_id, 0)
    }

    /// What this agent said there.
    pub fn said_by(&self, room_id: &str, agent: &str) -> Vec<Value> {
        let mut messages = self.messages(room_id);
        messages.retain(|message| message["from_agent"] == agent);
        messages
    }

    pub fn halt(&self, room_id: &str) {
        self.state().halted(room_id, "usr-owner");
        self.told();
    }

    pub fn go_on(&self, room_id: &str) {
        self.state().rooms.get_mut(room_id).unwrap().stopped = false;
    }

    // ---- how it behaves ------------------------------------------------------------------------------

    /// Has it answer nothing but that it cannot, or go on.
    pub fn away(&self, away: bool) {
        self.state().away = away;
        if away {
            self.cut();
        }
    }

    /// This Host does not reach it any more, as if it was off or offline, or does again.
    pub fn is_shut_to(&self, host_id: &str, shut: bool) {
        let mut state = self.state();
        match shut {
            true => state.shut_to.insert(host_id.to_owned()),
            false => state.shut_to.remove(host_id),
        };
        drop(state);
        self.cut();
    }

    /// Has something stand in front of it, as in front of a real one: while it is away that
    /// answers, without a word.
    pub fn is_fronted(&self) {
        self.state().fronted = true;
    }

    /// Has the next request like this (`PUT /v1/…`) be carried out, and its answer be lost.
    pub fn loses(&self, request: &str) {
        self.state().lost = Some(request.to_owned());
    }

    /// Has every request to this address wait for its answer; with a method before it only those.
    pub fn holds(&self, path: &str) {
        self.state().held = Some(path.to_owned());
    }

    /// Has the next request like this be carried out and its answer be lost, and every request
    /// like `held` wait for its answer from then on.
    pub fn loses_then_holds(&self, request: &str, held: &str) {
        self.loses(request);
        self.state().then_held = Some(held.to_owned());
    }

    /// Has the next request like this be carried out and its answer be lost, and be away from then
    /// on.
    pub fn loses_then_is_away(&self, request: &str) {
        self.loses(request);
        self.state().then_away = true;
    }

    /// Answers what waits, and has every request like this one wait from then on.
    pub fn holds_instead(&self, path: &str) {
        self.holds(path);
        self.told();
    }

    /// Answers what waits, and holds nothing back any more.
    pub fn lets_through(&self) {
        self.state().held = None;
        self.told();
    }

    /// Has it be a server from before a room could be read from its end.
    pub fn older(&self) {
        self.state().older = true;
    }

    /// Ends every stream that is open.
    pub fn cut(&self) {
        self.state().cut += 1;
        self.told();
    }

    /// Every request it was sent.
    pub fn received(&self) -> Vec<Received> {
        self.state().received.clone()
    }

    /// How many requests of this method there were to an address that begins so.
    pub fn asked(&self, method: &str, path: &str) -> usize {
        let received = self.received();
        let these = received.iter();
        these
            .filter(|one| one.method == method && one.path.starts_with(path))
            .count()
    }

    /// Whether these words reached it, in whatever way.
    pub fn knows(&self, words: &str) -> bool {
        let received = self.received();
        received
            .iter()
            .any(|one| one.body.contains(words) || one.path.contains(words))
    }
}

impl Drop for OrgServer {
    fn drop(&mut self) {
        self.cut();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn named(who: &str, role: &str, groups: &[String]) -> Person {
    let mut name = who.to_owned();
    name[..1].make_ascii_uppercase();
    Person {
        id: format!("usr-{who}"),
        name,
        email: format!("{who}@example.test"),
        role: role.to_owned(),
        groups: groups.to_vec(),
        bio: String::new(),
        picture: None,
        profile: 1,
    }
}

fn first_policy(org_id: &str) -> Map<String, Value> {
    let policy = json!({
        "org_id": org_id,
        "revision": 1,
        "issued_at": now_ms(),
        "effective_classification": "internal",
        "require_local_stt": false,
        "managed_mode": false,
        "routing": null,
        "org_rules": [],
        "group_rules": [],
        "denied_tools": [],
        "denied_domains": [],
        "skills": [],
        "mcp_servers": [],
    });
    policy.as_object().unwrap().clone()
}

impl World {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn told(&self) {
        self.news.send_modify(|news| *news += 1);
    }
}

impl State {
    fn public_key(&self) -> String {
        base64(self.key.public_key().as_ref())
    }

    /// With the organization's signature on it.
    fn signed(&self, mut value: Value, under: &str) -> Value {
        let signature = self.key.sign(canonical(&value).as_bytes());
        value[under] = json!(base64(signature.as_ref()));
        value
    }

    /// Signs this person in on a device of theirs.
    fn session(&mut self, person: &str) -> Value {
        let sign_in = SignIn {
            person: person.to_owned(),
            device: random("dev_"),
            host_id: None,
        };
        self.session_on(sign_in)
    }

    fn session_on(&mut self, sign_in: SignIn) -> Value {
        let (access, refresh) = (random("pod_at_"), random("pod_rt_"));
        let device = sign_in.device.clone();
        let user = self.shown(&self.people[&sign_in.person]);
        self.access.insert(access.clone(), sign_in.clone());
        self.refresh.insert(refresh.clone(), sign_in);
        json!({
            "user": user, "device_id": device, "access_token": access, "refresh_token": refresh,
        })
    }

    /// Takes back the sign-ins that `whose` names, and answers how many of them were Hosts'.
    fn takes_back(&mut self, whose: impl Fn(&SignIn) -> bool) -> usize {
        let before = self.hosts.len();
        for signed_in in [&mut self.access, &mut self.hosts] {
            let gone = signed_in.iter().filter(|(_, who)| whose(who));
            self.taken_back.extend(gone.map(|(token, _)| token.clone()));
            signed_in.retain(|_, who| !whose(who));
        }
        self.refresh.retain(|_, who| !whose(who));
        before - self.hosts.len()
    }

    fn shown(&self, person: &Person) -> Value {
        json!({
            "id": person.id, "user_id": person.id, "kind": "human", "email": person.email,
            "display_name": person.name, "bio": person.bio, "role": person.role,
            "status": "active", "groups": person.groups, "admin_groups": [],
            "group_admin_group_ids": [], "avatar_media_id": person.picture_id(),
            "avatar_url": person.picture_at(), "profile_revision": person.profile,
            "device_id": null, "host_id": null, "for_owner": null,
            "settings": {
                "new_devices": "ask", "agents_read_chats": "invited",
                "before_sharing": "clean",
                "agents_may": {
                    "seat": "asked", "call": "asked", "share": "asked", "write": "never",
                    "decide": "never",
                },
            },
        })
    }

    fn invited(&mut self, invitation: Invitation) -> Value {
        let code = random("code_");
        self.invitations.insert(code.clone(), invitation);
        json!({
            "invite_id": random("inv_"),
            "code": code,
            "join_url": format!("pod://org-join?org_id={}&code={code}", self.org_id),
        })
    }

    /// The policy of one person, signed.
    fn bundle(&self, person: &str) -> Value {
        let mut bundle = self.policy.clone();
        bundle.insert("user_id".to_owned(), json!(person));
        bundle.insert("groups".to_owned(), json!(self.people[person].groups));
        self.signed(Value::Object(bundle), "signature")
    }

    // ---- rooms -----------------------------------------------------------------------------------------

    fn enters(&self, person: &str, room_id: &str) -> Result<&Room, Refused> {
        let room = self.rooms.get(room_id);
        let room = room.ok_or_else(|| refused(404, "room_not_found"))?;
        let who = &self.people[person];
        let member = room.members.contains(person) || room.guests.contains(person);
        // Between two people there is nobody else, whatever they are in the organization.
        let by_role = who.role != "guest"
            && room.kind != "dm"
            && (matches!(who.role.as_str(), "owner" | "admin")
                || room.group.as_ref().is_some_and(|g| who.groups.contains(g)));
        if member || by_role {
            Ok(room)
        } else {
            Err(refused(403, "room_forbidden"))
        }
    }

    fn room_row(&self, person: &str, room_id: &str) -> Value {
        let room = &self.rooms[room_id];
        let name = self.called(person, room_id);
        json!({
            "room_id": room_id, "name": name, "kind": room.kind, "group_slug": room.group,
            "max_hops": room.max_hops, "stopped": room.stopped, "created_at": 1,
        })
    }

    fn opened(&mut self, person: &str, asked: &Value) -> Result<Value, Refused> {
        let many = |key: &str| -> BTreeSet<String> {
            let ids = asked[key].as_array().cloned().unwrap_or_default();
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let (mut members, guests) = (many("member_user_ids"), many("guest_user_ids"));
        if members
            .union(&guests)
            .any(|id| !self.people.contains_key(id))
        {
            return Err(refused(400, "invalid_room_member"));
        }
        members.insert(person.to_owned());
        let room_id = random("room_");
        let room = Room {
            name: asked["name"].as_str().unwrap_or_default().to_owned(),
            kind: asked["kind"].as_str().unwrap_or("group").to_owned(),
            group: asked["group_slug"].as_str().map(str::to_owned),
            max_hops: asked["max_hops"].as_u64().unwrap_or(2),
            stopped: false,
            members,
            guests,
        };
        self.rooms.insert(room_id.clone(), room);
        Ok(self.room_row(person, &room_id))
    }

    /// Takes a message, and hands it on signed.
    fn take(
        &mut self,
        by: artifacts::By<'_>,
        room_id: &str,
        said: &Value,
    ) -> Result<Value, Refused> {
        if said["body"].as_str().unwrap_or_default().is_empty() {
            return Err(refused(400, "empty_body"));
        }
        let person = by.person;
        let room = self.enters_as(by, room_id)?;
        self.voice(by, room_id, said["from_agent"].as_str())?;
        // One that it has by this name is the same one, whatever it says now.
        let agent = said["from_agent"].as_str().unwrap_or_default();
        let name = said["client_message_id"].as_str();
        let name = name.filter(|_| !self.before_chats);
        if name.is_some_and(|name| !(1..=64).contains(&name.chars().count())) {
            return Err(refused(400, "invalid_client_message_id"));
        }
        let name = name.map(|name| [room_id, person, agent, name].map(str::to_owned));
        if let Some(sent) = name.as_ref().and_then(|name| self.named.get(name)) {
            return Ok(sent.clone());
        }
        if room.stopped {
            return Err(refused(409, "room_stopped"));
        }
        let hop_count = said["hop_count"].as_u64().unwrap_or(0);
        if hop_count > room.max_hops {
            return Err(refused(409, "hop_limit_exceeded"));
        }
        let guest = room.guests.contains(person) || self.people[person].role == "guest";
        self.shown_by_message(by, room_id, said)?;
        let who = &self.people[person];
        let list = |key: &str| said.get(key).cloned().unwrap_or_else(|| json!([]));
        let seq = self.seq + 1;
        let message = json!({
            "id": random("msg_"),
            "seq": seq,
            "room_id": room_id,
            "from_user_id": who.id,
            "from_display_name": who.name,
            "from_agent": said["from_agent"],
            "trust_tier": if guest { "external_peer" } else { "internal" },
            "body": said["body"],
            "mentions": list("mentions"),
            "reply_to": said["reply_to"],
            "hop_count": hop_count,
            "artifacts": list("artifacts"),
            "ts_ms": now_ms(),
        });
        let message = self.signed(message, "org_signature");
        self.seq = seq;
        if let Some(name) = name {
            self.named.insert(name, message.clone());
        }
        self.log.push(Told {
            room: room_id.to_owned(),
            name: "message",
            id: seq,
            data: message.clone(),
        });
        let notice = json!({
            "org_id": self.org_id, "room_id": room_id, "notice": "message", "seq": seq,
            "ts_ms": message["ts_ms"],
        });
        self.tells("room_notice", notice, self.in_room(room_id));
        Ok(message)
    }

    fn messages(&self, room_id: &str, after: u64) -> Vec<Value> {
        let these = self
            .log
            .iter()
            .filter(|told| told.name == "message" && told.room == room_id && told.id > after);
        these.map(|told| told.data.clone()).collect()
    }

    fn halted(&mut self, room_id: &str, by: &str) {
        self.rooms.get_mut(room_id).unwrap().stopped = true;
        let last = self.messages(room_id, 0);
        let last = last.last().and_then(|message| message["seq"].as_u64());
        self.log.push(Told {
            room: room_id.to_owned(),
            name: "room-stopped",
            id: last.unwrap_or(0),
            data: json!({
                "room_id": room_id, "stopped": true, "stopped_by": by, "ts_ms": now_ms(),
            }),
        });
    }
}
