//! Teammates: who is in one's organizations, and one's chats with them.
//!
//! It stands beside the [`Engine`](crate::Engine), which reads Hosts. What is
//! here belongs to an organization, and no Host is asked for it or told of it,
//! except where the person brings an agent of it into a chat ([`OwnComputer`]).
//!
//! Threading is the engine's: [`People`] lives on the UI thread. An answer
//! arrives on another thread, calls the UI's `wake`, and is taken in by the
//! next [`People::pump`].
//!
//! Every organization is a world of its own, with its own chats, names,
//! pictures and folder on this computer. What an answer of one of them does
//! goes through that one's number ([`Organization::run`]), and nothing is
//! ever looked up by a person's ID alone.

mod account;
mod at_work;
mod attached;
mod calls;
mod chats;
mod decided;
mod choices;
mod circles;
mod copying;
mod disk;
mod ending;
mod files;
mod find;
mod invite;
mod list;
mod look_up;
mod named;
mod opened;
mod outgoing;
mod pictures;
mod reading;
mod saving;
mod shelf;
mod unsent;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{
    CallId, DirectMessage, OrgAbilities, OrgConnection, OrgDevice, OrgEvent, OrgFailure, OrgKey, OrgMember, OrgProfile, RoomId,
};
use clarp_core::people::{Attachment, Attachments, Outbox, Place, Saved};
use clarp_net::KeptFiles;
use clarp_net::org::{OrgEventSignal, OrgHttpClient};
use tokio::runtime::Handle;

pub use account::{Account, SignOut};
pub use clarp_calls::{Begin, Picture as CallPicture, Them, Trouble, Whose};
pub use calls::{CallOver, CallStage, LiveCall, Ring};
pub use chats::Person;
pub use choices::OwnChoices;
pub use decided::{OwnWish, Remote};
pub use invite::{OwnAgent, OwnComputer};
pub use list::{Called, OnTheLine, PersonRow};
pub use look_up::{Found, FoundPerson, Hit, Hits};
pub use opened::Opened;
pub use outgoing::NewFile;
pub use pictures::Picture;
pub use saving::SavedWords;

use chats::{Known, Open};
use disk::Disk;
use pictures::Shown;
use reading::{Once, Reading};

/// Before something that failed for a passing reason is asked for again.
const AGAIN: Duration = Duration::from_secs(2);
/// A computer that waits to be allowed may not be told when it is, so it asks.
const ALLOWED_YET: Duration = Duration::from_secs(20);

/// One organization the person belongs to.
pub struct Membership {
    pub connection: OrgConnection,
    pub access: Access,
}

/// Whether the person is signed in there, as far as it is known.
pub enum Access {
    /// This computer is still looking for it. What was saved is shown, and
    /// what is written waits.
    Soon,
    /// None was found, and nobody has said that it is over: what keeps it may
    /// be locked. What was saved is shown, and the person signs in again.
    Missing,
    /// It is over for good. Nothing of the organization stays here.
    Ended,
    /// The organization has taken the person out, and nothing stays either.
    Removed,
    Open(OrgHttpClient),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Nothing was heard yet.
    Connecting,
    Connected,
    /// Its server is away. What was saved is shown, and what is written waits.
    Offline,
    /// The person signs in again.
    SignedOut,
    /// Its server is from before this app, and has no chats of people.
    Outdated,
    /// It has taken the person out. Nothing of it is kept here.
    Removed,
}

/// What changed, for the UI to refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeopleChange {
    /// The list of chats, or a name, a mark or a line in it.
    Chats,
    /// The rows of a chat, or whether they are being read.
    Conversation(ChatKey),
    /// Who somebody is, or what is chosen for the chat with them.
    Person(ChatKey),
    /// A chat is closed to this person, or without a name all those of an
    /// organization. What was written there and not sent goes too.
    Closed(OrgKey, Option<UserId>),
    /// The files that wait with the draft to somebody.
    Attached(ChatKey),
    /// Why a file that was to wait there cannot be sent.
    NotAttached(String),
    /// An organization, one's account in it, or its connection.
    Account,
    Picture(OrgKey, UserId),
    Found,
    Hits,
    /// An artifact somebody looks at, by its ID there.
    Artifact(OrgKey, String),
    /// Which of the person's own agents can be brought into a chat.
    OwnAgents,
    /// What the person's own computers do in an organization.
    OwnChoices(OrgKey),
    /// Words of a chat that were to be kept.
    Saved(SavedWords),
    /// Something new was said by somebody else.
    Arrived(News),
    /// The call this person is in, or who calls them.
    Call,
    /// How loud somebody is, or a new picture of them.
    CallSeen,
    /// Somebody called, and nobody took it.
    Missed { chat: ChatKey, video: bool },
    /// Why something that the person asked for was not done.
    NotDone(String),
}

/// A message to tell the person about. Whether they are looking at the chat
/// already is for the UI to know.
#[derive(Clone, PartialEq, Eq)]
pub struct News {
    pub chat: ChatKey,
    pub title: String,
    pub text: String,
    pub seq: i64,
}

/// Without who said it and what: this ends up in messages.
impl std::fmt::Debug for News {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("News").field("chat", &self.chat).field("seq", &self.seq).finish_non_exhaustive()
    }
}

pub struct Organization {
    pub key: OrgKey,
    pub name: String,
    pub color: Option<usize>,
    pub link: Link,
    /// Since when it is so. A connection that comes back at once was no loss.
    pub since: Instant,
    pub abilities: OrgAbilities,
    pub profile: Option<OrgProfile>,
    pub account: Account,
    /// Another device of this person has to allow this computer first.
    pub waits: bool,
    /// Why its people cannot be written to, when it is none of these.
    pub refused: Option<String>,
    pub devices: Vec<OrgDevice>,

    me: UserId,
    place: Place,
    client: Option<OrgHttpClient>,
    /// Tells its answers from those of an account that was here before it.
    run: u64,
    /// Its stream of events is open.
    listening: bool,
    /// What was saved is read.
    ready: bool,
    /// See [`Organization::is_over`].
    over: bool,
    /// What it can do was heard, and nothing was asked of it since.
    carded: bool,
    /// What it can do was heard since the app began.
    told: bool,
    card: Once,
    list: Once,
    /// How many times the list was asked for.
    lists: u64,
    /// The list was read since the app began.
    listed: bool,
    /// What was saved is being read.
    reading: bool,
    /// It asks again in a while whether this computer is allowed.
    asks_later: bool,
    chats: HashMap<UserId, Known>,
    members: HashMap<UserId, OrgMember>,
    asked_for: HashMap<UserId, Once>,
    talks: HashMap<UserId, Open>,
    opened: HashMap<String, Opened>,
    named: named::Named,
    circles: circles::Circles,
    /// The readers of the artifacts whose files were asked for.
    files: HashMap<String, KeptFiles>,
    /// Artifacts this person may not read any more, whatever showed them.
    closed: HashSet<String>,
    own: invite::Own,
    chosen: choices::Chosen,
    decided: decided::Decided,
    asked: account::Asked,
    agreed: calls::Agreed,
    answering: Vec<at_work::Answering>,
    /// The call this computer was in when the app was last there, and whether
    /// the person was muted.
    was_in: Option<(CallId, bool)>,
    /// Rooms something was said in that the list does not have, by how many
    /// times it had been asked for then.
    unknown_rooms: HashMap<RoomId, u64>,
    /// Those that are no chats of two people.
    other_rooms: HashSet<RoomId>,
    outbox: Outbox,
    out: outgoing::Going,
    attachments: Attachments,
    /// Goes up when the profile was saved.
    next_picture: Option<Arc<[u8]>>,
    pictures: RefCell<HashMap<UserId, Shown>>,
    unsaved: Unsaved,
    unwritten: unsent::Unwritten,
}

#[derive(Default)]
struct Unsaved {
    list: bool,
    outbox: bool,
    attachments: bool,
    talks: HashSet<UserId>,
    /// The list as it was written last.
    written: String,
}

type Then = Box<dyn FnOnce(&mut People, usize) + Send>;

/// Brings an answer to the UI thread, for the organization it belongs to.
#[derive(Clone)]
struct Back {
    run: u64,
    tell: Sender<(u64, Then)>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Back {
    fn send(&self, then: impl FnOnce(&mut People, usize) + Send + 'static) {
        if self.tell.send((self.run, Box::new(then))).is_ok() {
            (self.wake)();
        }
    }
}

/// Both ends of what the other threads answer.
type Answers = (Sender<(u64, Then)>, Receiver<(u64, Then)>);

pub struct People {
    runtime: Handle,
    root: PathBuf,
    wake: Arc<dyn Fn() + Send + Sync>,
    disk: Disk,
    answers: Answers,
    orgs: Vec<Organization>,
    runs: u64,
    changes: Vec<PeopleChange>,
    /// What it tells now is handed over by the pump that is running.
    pumping: bool,
    found: look_up::Asking<OrgMember, Found>,
    hits: look_up::Asking<DirectMessage, Hits>,
    finding: find::Finding,
    calls: calls::Calls,
    driver: Option<decided::Driver>,
    /// Who does what is asked for now, when it is not the person.
    acting: Option<Remote>,
    /// Tells words that are kept from those that were kept before.
    keeping: String,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl People {
    /// `root` is a folder of this app for what it knows of teammates.
    pub fn new(runtime: Handle, root: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            runtime,
            root,
            wake: Arc::new(wake),
            disk: Disk::new(),
            answers: channel(),
            orgs: Vec::new(),
            runs: 0,
            changes: Vec::new(),
            pumping: false,
            found: Default::default(),
            hits: Default::default(),
            finding: Default::default(),
            calls: Default::default(),
            keeping: saving::another(),
            driver: None,
            acting: None,
        }
    }

    pub fn organizations(&self) -> &[Organization] {
        &self.orgs
    }

    pub fn organization(&self, key: &OrgKey) -> Option<&Organization> {
        self.orgs.iter().find(|org| org.key == *key)
    }

    // ---- which organizations there are

    /// All organizations the person belongs to now. One that is not among
    /// them any more takes along what was saved of it.
    pub fn set_memberships(&mut self, memberships: Vec<Membership>) {
        let mut before = std::mem::take(&mut self.orgs);
        let (mut begin, mut missing, mut ends) = (Vec::new(), Vec::new(), Vec::new());
        for Membership { connection, access } in memberships {
            let key = connection.key();
            let Some(me) = UserId::new(&connection.user_id) else { continue };
            let mut org = match before.iter().position(|org| org.key == key && org.me == me) {
                Some(at) => before.remove(at),
                None => {
                    self.runs += 1;
                    Organization::new(key, me, self.runs, &self.root)
                }
            };
            org.name = connection.org_name;
            org.color = connection.color;
            match access {
                Access::Open(client) => {
                    org.over = false;
                    if org.client.replace(client).is_none() || matches!(org.link, Link::SignedOut | Link::Removed) {
                        org.set_link(Link::Connecting);
                        begin.push(org.run);
                    }
                }
                Access::Missing => {
                    let was_in = org.client.take().is_some();
                    org.listening = false;
                    org.close_files();
                    if org.link != Link::Removed && org.set_link(Link::SignedOut) || was_in {
                        missing.push(org.run);
                    }
                }
                Access::Ended => ends.push((org.run, Link::SignedOut)),
                Access::Removed => ends.push((org.run, Link::Removed)),
                // One that is open stays so while it is looked for again.
                Access::Soon => {
                    if org.client.is_none() && !org.over {
                        org.set_link(Link::Connecting);
                    }
                }
            }
            self.orgs.push(org);
        }
        for mut org in before {
            org.close_files();
            self.disk.remove(org.place.folder().to_owned());
        }
        if !self.orgs.is_empty() {
            let (root, keep) = (self.root.clone(), self.orgs.iter().map(|org| org.place.folder().to_owned()).collect::<Vec<_>>());
            self.disk.run(move || disk::sweep(&root, &keep));
        }
        for (run, link) in ends {
            if let Some(at) = self.place_of(run) {
                self.end(at, link);
            }
        }
        for at in 0..self.orgs.len() {
            if !self.orgs[at].ready {
                self.read_saved(at);
            } else if begin.contains(&self.orgs[at].run) {
                self.greet(at);
            }
        }
        for at in missing.into_iter().filter_map(|run| self.place_of(run)).collect::<Vec<_>>() {
            self.calls_end_in(at, CallOver::SignedOut);
            self.read_all_on(at);
        }
        self.forget_answers();
        self.calls_follow();
        self.tell(PeopleChange::Account);
        self.tell(PeopleChange::Chats);
    }

    fn read_saved(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if std::mem::replace(&mut org.reading, true) {
            return;
        }
        let (place, back) = (org.place.clone(), self.back(at));
        self.disk.run(move || {
            disk::remove_halves(place.folder());
            let read = |path| std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
            let saved = read(place.list()).as_ref().map(Saved::from_json).unwrap_or_default();
            let outbox = read(place.outbox()).as_ref().map(Outbox::restore).unwrap_or_default();
            let mut attachments = read(place.attached()).as_ref().map(Attachments::restore).unwrap_or_default();
            let waiting: HashSet<_> = outbox.all().flat_map(|message| &message.files).map(|file| &file.path).collect();
            // The app can end between writing the two. What went with a
            // message does not wait with the draft as well.
            let there = |file: &Attachment| file.problem.is_some() || std::path::Path::new(&file.path).is_file();
            let went = attachments.retain(|file| !waiting.contains(&file.path) && there(file));
            // A copy that no message and no draft has any more is of no use.
            let kept: Vec<_> = waiting.into_iter().chain(attachments.all().map(|file| &file.path)).map(PathBuf::from).collect();
            disk::remove_all(place.folder(), Place::FILES, &kept);
            let call: Option<serde_json::Value> = read(place.call());
            let was_in = call.and_then(|note| Some((CallId::restore(&note)?, note["muted"] == true)));
            back.send(move |people, at| {
                people.orgs[at].was_in = was_in;
                people.orgs[at].unsaved.attachments |= went;
                people.take_saved(at, saved, outbox, attachments);
            });
        });
    }

    fn take_saved(&mut self, at: usize, saved: Saved, mut outbox: Outbox, mut attachments: Attachments) {
        let org = &mut self.orgs[at];
        org.reading = false;
        org.ready = true;
        org.profile = org.profile.take().or(saved.me);
        org.members.extend(saved.members.into_iter().map(|member| (member.user.clone(), member)));
        for chat in saved.chats {
            org.chats.insert(chat.peer.user.clone(), Known::saved(chat));
        }
        outbox.join(std::mem::take(&mut org.outbox));
        org.outbox = outbox;
        attachments.join(std::mem::take(&mut org.attachments));
        org.attachments = attachments;
        for user in org.talks.keys() {
            self.changes.push(PeopleChange::Attached(org.chat_with(user)));
        }
        if org.waits {
            self.forget_chats(at);
        }
        self.tell(PeopleChange::Chats);
        self.tell(PeopleChange::Account);
        self.greet(at);
    }

    // ---- what the organization says by itself

    pub fn heard(&mut self, key: &OrgKey, signal: OrgEventSignal) {
        // Whoever listened for the sign-in that is over may not know it yet.
        let Some(at) = self.orgs.iter().position(|org| org.key == *key && !org.over) else { return };
        match signal {
            OrgEventSignal::Connected(true) => {
                self.orgs[at].listening = true;
                if std::mem::take(&mut self.orgs[at].carded) {
                    self.can_do(at, self.orgs[at].abilities);
                } else {
                    self.greet(at);
                }
            }
            OrgEventSignal::Connected(false) => {
                self.orgs[at].listening = false;
                self.link(at, Link::Offline);
            }
            OrgEventSignal::SignedOut => self.link(at, Link::SignedOut),
            OrgEventSignal::Unsupported => self.link(at, Link::Outdated),
            OrgEventSignal::Event(OrgEvent::Room(notice)) => self.said_in(at, &notice),
            OrgEventSignal::Event(OrgEvent::Direct(_)) => self.read_list(at),
            OrgEventSignal::Event(OrgEvent::AtWork(work)) => self.agent_works(at, work),
            OrgEventSignal::Event(OrgEvent::Call(news)) => {
                self.call_told(at, &news);
                self.calls_changed_in(at, &news.room);
                self.read_list(at);
            }
            OrgEventSignal::Event(OrgEvent::Member(change)) => self.member_changed(at, &change),
            OrgEventSignal::Event(OrgEvent::Own(change)) => self.own_changed(at, change),
            OrgEventSignal::Event(OrgEvent::Artifact(change)) => self.artifact_changed(at, &change),
            OrgEventSignal::Event(OrgEvent::ArtifactAccess(change)) => self.access_changed(at, &change),
            OrgEventSignal::Event(OrgEvent::ArtifactGone(id)) => self.artifact_over(at, &id),
        }
    }

    /// Asks what the organization can do. The rest follows from that.
    fn greet(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if !org.ready || org.client.is_none() || !org.card.begin() {
            return;
        }
        self.ask(at, |client| async move { client.abilities().await }, |people, at, answer| {
            let org = &mut people.orgs[at];
            org.card.end();
            match answer {
                Ok(abilities) => people.can_do(at, abilities),
                Err(OrgFailure::SignedOut) => {}
                Err(_) if org.listening => people.after(at, AGAIN, Self::greet),
                Err(_) => people.link(at, Link::Offline),
            }
        });
    }

    fn can_do(&mut self, at: usize, abilities: OrgAbilities) {
        let org = &mut self.orgs[at];
        if std::mem::replace(&mut org.abilities, abilities) != abilities {
            // It sends its files another way now.
            org.close_files();
        }
        org.told = true;
        if !org.listening {
            // Its stream brings the rest, and nothing is missed before that.
            org.carded = true;
            return;
        }
        self.link(at, if abilities.direct_messages { Link::Connected } else { Link::Outdated });
        if abilities.profiles {
            self.read_profile(at);
            self.read_my_devices(at);
        }
        self.read_list(at);
        self.read_standing(at);
        self.send_at_once(at);
        for user in self.orgs[at].talks.keys().cloned().collect::<Vec<_>>() {
            self.read_member(at, &user);
            self.read_named(at, &user, false);
            self.read_calls(at, &user);
        }
        self.read_all_opened(at);
        self.read_all_named(at);
        self.circles_again(at);
        self.try_pictures_again(at);
    }

    fn link(&mut self, at: usize, link: Link) {
        // Only signing in again ends that.
        if self.orgs[at].link == Link::Removed || !self.orgs[at].set_link(link) {
            return;
        }
        self.tell(PeopleChange::Account);
        if link == Link::SignedOut {
            self.calls_end_in(at, CallOver::SignedOut);
        }
        self.read_all_on(at);
    }

    fn read_all_on(&mut self, at: usize) {
        for user in self.orgs[at].talks.keys().cloned().collect::<Vec<_>>() {
            self.read_on(at, &user);
        }
    }

    // ---- answers

    /// Takes in what arrived, writes down what changed, and says what the
    /// window has to show again.
    pub fn pump(&mut self) -> Vec<PeopleChange> {
        self.pumping = true;
        // Whoever acts now has asked for none of this.
        let by = self.acts_for(None);
        while let Ok((run, then)) = self.answers.1.try_recv() {
            if let Some(at) = self.orgs.iter().position(|org| org.run == run) {
                then(self, at);
            }
        }
        self.hear_calls();
        self.settle_calls();
        self.save();
        self.acts_for(by);
        self.pumping = false;
        std::mem::take(&mut self.changes)
    }

    fn tell(&mut self, change: PeopleChange) {
        if matches!(change, PeopleChange::Arrived(_)) || !self.changes.contains(&change) {
            self.changes.push(change);
        }
        if !self.pumping {
            (self.wake)();
        }
    }

    fn back(&self, at: usize) -> Back {
        Back { run: self.orgs[at].run, tell: self.answers.0.clone(), wake: self.wake.clone() }
    }

    /// The way to an organization for whoever acts now. None when nobody is
    /// signed in there.
    fn way_to(&self, at: usize) -> Option<OrgHttpClient> {
        let org = &self.orgs[at];
        Some(self.speaks_for(&org.key, self.acting.as_ref(), org.client.clone()?))
    }

    /// Asks the organization, and takes in its answer. False when nobody is
    /// signed in there.
    fn ask<T: Send + 'static, F: Future<Output = Result<T, OrgFailure>> + Send + 'static>(
        &self,
        at: usize,
        request: impl FnOnce(OrgHttpClient) -> F,
        then: impl FnOnce(&mut Self, usize, Result<T, OrgFailure>) + Send + 'static,
    ) -> bool {
        let Some(client) = self.way_to(at) else { return false };
        let (acting, back, request) = (self.acting.clone(), self.back(at), request(client));
        self.runtime.spawn(async move {
            let answer = request.await;
            back.send(move |people, at| {
                // What follows from it is done for the same one.
                let before = std::mem::replace(&mut people.acting, acting);
                match &answer {
                    Err(OrgFailure::SignedOut) => people.link(at, Link::SignedOut),
                    Err(failure) if failure.is("device_not_approved") => people.must_wait(at),
                    Err(failure) if failure.removes_member() => people.end(at, Link::Removed),
                    _ => {}
                }
                then(people, at, answer);
                people.acting = before;
            });
        });
        true
    }

    /// The same for what the app does by itself, because it is on the screen,
    /// and for what ends a call or keeps it from being written down. No agent
    /// is named for it, whoever brought it about. It opens nothing, and it may
    /// not fail because of who that was.
    fn ask_itself<T: Send + 'static, F: Future<Output = Result<T, OrgFailure>> + Send + 'static>(
        &mut self,
        at: usize,
        request: impl FnOnce(OrgHttpClient) -> F,
        then: impl FnOnce(&mut Self, usize, Result<T, OrgFailure>) + Send + 'static,
    ) -> bool {
        let before = self.acts_for(None);
        let asked = self.ask(at, request, then);
        self.acts_for(before);
        asked
    }

    fn after(&self, at: usize, wait: Duration, then: impl FnOnce(&mut Self, usize) + Send + 'static) {
        let back = self.back(at);
        self.runtime.spawn(async move {
            tokio::time::sleep(wait).await;
            back.send(then);
        });
    }

    /// The same for what is asked for once more: it is still for whoever acts
    /// now.
    fn again(&self, at: usize, wait: Duration, then: impl FnOnce(&mut Self, usize) + Send + 'static) {
        let acting = self.acting.clone();
        self.after(at, wait, move |people, at| {
            let before = people.acts_for(acting);
            then(people, at);
            people.acts_for(before);
        });
    }

    fn find(&self, chat: &ChatKey) -> Option<(usize, UserId)> {
        let ChatKey::Teammate { org, user } = chat else { return None };
        Some((self.orgs.iter().position(|known| known.key == *org)?, user.clone()))
    }

    fn at(&self, key: &OrgKey) -> Option<usize> {
        self.orgs.iter().position(|org| org.key == *key)
    }
}

impl Organization {
    fn new(key: OrgKey, me: UserId, run: u64, root: &std::path::Path) -> Self {
        Self {
            place: Place::new(root, &key, &me),
            key,
            name: String::new(),
            color: None,
            link: Link::Connecting,
            since: Instant::now(),
            abilities: OrgAbilities::default(),
            profile: None,
            account: Account::default(),
            waits: false,
            refused: None,
            devices: Vec::new(),
            me,
            client: None,
            run,
            listening: false,
            ready: false,
            over: false,
            carded: false,
            told: false,
            card: Once::default(),
            list: Once::default(),
            lists: 0,
            listed: false,
            reading: false,
            asks_later: false,
            chats: HashMap::new(),
            members: HashMap::new(),
            asked_for: HashMap::new(),
            talks: HashMap::new(),
            opened: HashMap::new(),
            named: Default::default(),
            circles: Default::default(),
            files: HashMap::new(),
            closed: HashSet::new(),
            own: Default::default(),
            chosen: Default::default(),
            agreed: Default::default(),
            answering: Vec::new(),
            decided: Default::default(),
            asked: Default::default(),
            was_in: None,
            unknown_rooms: HashMap::new(),
            other_rooms: HashSet::new(),
            outbox: Outbox::default(),
            out: Default::default(),
            attachments: Attachments::default(),
            next_picture: None,
            pictures: RefCell::default(),
            unsaved: Unsaved::default(),
            unwritten: Default::default(),
        }
    }

    pub fn me(&self) -> &UserId {
        &self.me
    }

    fn set_link(&mut self, link: Link) -> bool {
        let changed = self.link != link;
        if changed {
            self.link = link;
            self.since = Instant::now();
        }
        changed
    }

    /// Whether chats of people can be asked for now.
    fn answers(&self) -> bool {
        self.client.is_some() && self.link == Link::Connected && !self.waits
    }

    fn chat_with(&self, user: &UserId) -> ChatKey {
        ChatKey::Teammate { org: self.key.clone(), user: user.clone() }
    }

    fn to_save(&self) -> Saved {
        let kept = |user: &UserId| self.chats.contains_key(user) || self.talks.contains_key(user) || self.outbox.to(user).next().is_some();
        let mut chats: Vec<_> = self.chats.values().map(|known| known.chat.clone()).collect();
        chats.sort_by(|a, b| a.peer.user.cmp(&b.peer.user));
        let mut members: Vec<_> = self.members.values().filter(|member| kept(&member.user)).cloned().collect();
        members.sort_by(|a, b| a.user.cmp(&b.user));
        Saved { me: self.profile.clone(), chats, members }
    }
}
