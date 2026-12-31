//! Calls at the Host's edge: the record of a hands-free conversation with several agents.
//!
//! The rules are in [`clarp_kernel::calls`]. Here is where they are asked: by an app's
//! buttons (`POST /calls`, `/calls/add`, ...), by a message that carries its call
//! (`call_id` of a send), and by an agent's own tool. One request at a time: the calls are
//! read where the fleet keeps them when the first one comes, each phone's calls are kept
//! again when they changed, the apps are told of each change (`group-call`), and the agents
//! a change concerns find a quiet word about it in their conversations.
//!
//! The routes answer as the Python Host's do (`server/lib/routes/calls.py`,
//! `docs/group-calls.md`): the same statuses, bodies and words.
//!
//! And rings: an agent calls its owner ([`clarp_kernel::rings`], `docs/agent-rings.md`). The
//! phone shows an incoming call; answering starts a call with that agent, whose opening
//! line, voiced when the ring was placed, is heard first. A ring and the call it becomes
//! are one desk's, because an answer changes both.
//!
//! A ring may be held as a live voice call, and the owner may call an agent so: that is
//! [`live`], on the same desk and under the same lock.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use clarp_kernel::calls::{At, Call, Calls, Contact};
use clarp_kernel::rings::{self, Rings};
use serde_json::Value;

use crate::edge::App;
use crate::fleet::Directory;

/// What this desk keeps, declared once (`kept.rs`: the registry walks it at every start).
pub(crate) const KEPT: &[crate::kept::Kind] = &[
    crate::kept::Kind::rows(
        KIND,
        crate::kept::Key::Plain,
        crate::kept::fits::<Vec<Call>>,
    ),
    crate::kept::Kind::book(RINGS, crate::kept::Key::Plain, crate::kept::json),
    // The ring's id, as text.
    crate::kept::Kind::book(
        "opening_by_call",
        crate::kept::Key::Plain,
        crate::kept::text,
    ),
    crate::kept::Kind::rows(
        "opening_history",
        crate::kept::Key::Plain,
        crate::kept::fits::<rings::Ring>,
    ),
];

mod desk;
#[cfg(test)]
mod due_work_tests;
pub(crate) mod floor;
pub mod generation;
pub mod live;
pub mod opening;
pub mod opening_launch;
mod port;
mod routes;
pub(crate) mod stream;
pub(crate) mod tools;
mod transcript;

pub use desk::resume;
pub use floor::FloorRequest;
pub(crate) use live::{Voice, dial_at, dial_live};
pub use port::{CallResult, CallsPort};
use routes::{answered, ring_asked, text};
pub use routes::{caller, routes, routes_for};

/// What became of a request to ring, under the desk's lock.
enum Placing {
    /// It is answered already: the ring its event rang before.
    Told(Value),
    /// A ring held as a live voice call: placed, with nothing voiced.
    Placed(Box<live::Placed>),
    /// An ordinary ring: its line is voiced, and then it is placed.
    ToVoice(rings::Admitted),
}

/// The kind of thing a phone's calls are, among what is left with the fleet.
const KIND: &str = "call";

/// The kind of thing the rings are, and the names their parts are kept under.
const RINGS: &str = "ring";
const RINGS_KEPT: &str = "rings";
const AUDIT_KEPT: &str = "audit";
const SETTINGS_KEPT: &str = "settings";
const VOIP_KEPT: &str = "voip";
/// The phones that switched rings off for themselves, and the agents known to take the
/// user's calls live.
const PREFS_KEPT: &str = "prefs";
const TAKING_KEPT: &str = "taking";

/// How long after a ring is overdue its timer looks: by then it is overdue for certain.
const TIMER_SLACK: Duration = Duration::from_millis(500);
/// How long the one who placed a ring waits to hear what became of its push. The ring
/// rings either way.
const PUSH_WAIT: Duration = Duration::from_secs(25);

/// The calls and the rings of this Host.
struct Books {
    calls: Calls,
    rings: Rings,
    /// The agents known to take the user's calls live, as it is kept.
    taking: Option<String>,
    /// The sessions of the live calls that run now, by their call: how each is stopped.
    sessions: HashMap<String, live::Running>,
    /// The phones that hold a live call's socket now: one each.
    voices: HashSet<String>,
}

/// The desk of calls and rings. Its books are `None` until they were read where they are
/// kept.
/// The openings whose clip waits for its agent, by the agent's id: each ring, the kind of clip
/// and the admission it waits on.
type Unbound =
    std::collections::BTreeMap<String, Vec<(String, clarp_kernel::rings::binding::Kind, String)>>;

#[derive(Default)]
pub struct Desk {
    opening_turn: tokio::sync::Mutex<()>,
    /// The openings whose clip could not be bound at the start because their agent did not
    /// answer, by the agent's id: each ring and the admission it waits on. Recovered when that
    /// agent next hands a line over (`voice/held.rs`).
    unbound: tokio::sync::Mutex<Unbound>,
    tool_slots: std::sync::Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    books: tokio::sync::Mutex<Option<Books>>,
    /// Monotonic generation bumped whenever `books.rings` mutates, enabling lock-free steady-state
    /// live-voice audio frames when `books.rings` is unchanged since last verified.
    rings_generation: AtomicU64,
    /// The rings of the trail that ring no longer, by their ids: what is asked on a thread of the
    /// pusher's, which cannot wait for the books.
    over: std::sync::Mutex<HashSet<String>>,
    /// Set once `recover_openings` confirms no pending unretired openings exist; cleared whenever
    /// an opening is written to `opening_history` or enters `admitted`/`intended`.
    openings_recovered: AtomicBool,
    /// Cached `live::Shelf::taking` scan keyed by `DirStamp` + per-profile `FileStamp`s.
    taking_cache: std::sync::Mutex<Option<live::CachedTaking>>,
    /// One ring is placed at a time: from the moment it is admitted until it rings, while
    /// its opening line is voiced. Reading and answering wait for nobody's voice.
    placing: tokio::sync::Mutex<()>,
    /// The rings whose agents wait to hear how they ended (`clarp-admin call ring --wait`):
    /// by the call of the tool that placed each, with the moment it was called.
    waited_for: std::sync::Mutex<clarp_calls::state::WaitTracker>,
    /// Who is heard in the calls that are up.
    floors: floor::Floors,
    /// The live audio streams of phones that wait for their words.
    streams: stream::Streams,
}

/// The call a user is in with an agent, by how what the agent says reaches them there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InCall {
    /// The agent's lines are played as clips. The call's id.
    Clips(String),
    /// A voice holds the call live and says what it is handed. The call's id.
    Live(String),
}

impl Desk {
    /// The call the user is in with this agent now, where the agent can be heard. Nothing is changed
    /// by asking; calls that cannot be read are none.
    pub(crate) async fn call_with(&self, app: &App, agent_id: &str) -> Option<InCall> {
        let now_ms = app.clock.now_ms();
        let mut held = self.books.lock().await;
        let books = Self::read(&mut held, app).await.ok()?;
        let mut live = books.sessions.iter();
        if let Some((call_id, _)) = live.find(|(_, running)| running.is_with(agent_id)) {
            return Some(InCall::Live(call_id.clone()));
        }
        let call = books.calls.call_with(agent_id, now_ms)?;
        Some(InCall::Clips(call.call_id.clone()))
    }

    /// Hands the voice of a live call something of its agent's to say in the next pause, and
    /// the language it is in (`lang`) where that is known. Where the call is over by now it is not
    /// said.
    pub(crate) async fn say_live(&self, call_id: &str, id: &str, text: &str, lang: Option<&str>) {
        let held = self.books.lock().await;
        if let Some(running) = held.as_ref().and_then(|books| books.sessions.get(call_id)) {
            running.say(id, text, lang);
        }
    }

    /// What was said so far in a call a voice holds live: no chat has it while the call is up.
    /// Empty for every other call, whose words are in the chat.
    pub(crate) async fn said_live(&self, call: &InCall) -> String {
        let InCall::Live(call_id) = call else {
            return String::new();
        };
        let held = self.books.lock().await;
        let running = held.as_ref().and_then(|books| books.sessions.get(call_id));
        running.map(live::Running::said).unwrap_or_default()
    }

    /// Non-blocking check for whether any live voice call session is currently active.
    pub fn has_active_call(&self) -> bool {
        self.books
            .try_lock()
            .ok()
            .and_then(|books| books.as_ref().map(|b| !b.sessions.is_empty()))
            .unwrap_or(false)
    }

    /// Whether it is certain that no phone holds a live voice now, the Oracle's among them. False
    /// where the books cannot be looked at this moment.
    pub(crate) fn surely_no_voice(&self) -> bool {
        self.books.try_lock().is_ok_and(|books| {
            books
                .as_ref()
                .is_none_or(|books| books.sessions.is_empty() && books.voices.is_empty())
        })
    }

    /// Whether a ring was answered, declined, cancelled or missed by now. One the desk does not
    /// have says nothing.
    pub(crate) fn ring_is_over(&self, ring_id: &str) -> bool {
        self.over
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(ring_id)
    }

    fn note_what_rings(&self, rings: &Rings) {
        let over = rings.rings().iter().filter(|ring| ring.state != "ringing");
        *self
            .over
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            over.map(|ring| ring.ring_id.clone()).collect();
    }
}

/// What a request on the rings is given beside the books: the moment, the agents a name
/// may mean, any agent by its id, and a new id.
pub struct With<'a> {
    pub at: At<'a>,
    pub roster: &'a [Contact],
    pub known: &'a dyn Fn(&str) -> Option<rings::Caller>,
    pub new_id: &'a str,
    /// What of the Host a ring held as a live voice call is admitted and held by.
    pub world: rings::World<'a>,
    /// The live calls a request ended on their rings: their sessions are stopped before the
    /// books are let go of, so that a call is never retired and its session not told.
    pub stops: &'a RefCell<Vec<(String, String)>>,
}

impl With<'_> {
    fn people(&self) -> rings::People<'_> {
        rings::People {
            roster: self.roster,
            known: self.known,
        }
    }
}

pub(super) fn member_by_agent_id<'a>(
    directory: &'a Directory,
    agent_id: &str,
) -> Option<&'a std::sync::Arc<crate::fleet::Member>> {
    if let Some(member) = directory
        .named(agent_id)
        .filter(|member| member.record.agent_id == agent_id)
    {
        return Some(member);
    }
    directory
        .members
        .iter()
        .find(|member| member.record.agent_id == agent_id)
}

/// The agents that may be asked into a call: the ones an app shows as contacts.
pub(crate) fn roster(directory: &Directory) -> Vec<Contact> {
    let shown = directory
        .members
        .iter()
        .map(|member| &member.record)
        .filter(|record| record.archived_at_ms.is_none());
    shown
        .map(|record| Contact {
            session: record.session.clone(),
            agent_id: record.agent_id.clone(),
            persona: record.persona.clone(),
            helper: record.is_helper(),
        })
        .collect()
}
