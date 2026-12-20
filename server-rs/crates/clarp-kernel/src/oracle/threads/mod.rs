//! The memory of the Oracle's threads.
//!
//! A call of the Oracle belongs to a thread: what one owner and the Oracle's contact said to
//! each other, across calls. The Host keeps of a thread which connection has it now, what
//! was kept of the talk, the actions that were begun for the user's words (each under a name
//! that is the same whenever its place is asked for, so that none is begun twice), the work
//! that was handed on in it, and what its voice was told of. One connection has a thread at
//! a time: a call that begins takes it, and from then on the call before can change nothing
//! in it. When a call begins the voice is handed an excerpt of all that ([`history`]): whole
//! records within a bound, never half of one.
//!
//! This is the memory without a store: it is made of what was kept ([`Memory::kept`]), asked
//! and told as the Python Host's is, and says which of its rows changed ([`Memory::written`]),
//! each as one row of a kind with a name of its own. The Python Host's
//! `oracle_memory.py`, with `oracle_attention.claim_context` and
//! `oracle_result_context.result_payload`, held to them by
//! `tests/fixtures/oracle-memory-vectors.json`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::INTERNAL_PRIMARY_SESSION;
use super::conversation::{Claim, digest};
use super::delegations::{Delegation, Status};
use super::relay;
use crate::python;

/// How much may be kept of the talk of a thread, as it is written, in bytes.
pub const STATE_BYTES: usize = 2 * 1024 * 1024;
/// How long the excerpt of a thread may be, as it is written, in bytes.
pub const HISTORY_BYTES: usize = 6500;
/// How much room the newest result has in an excerpt, and how many agents are named in it.
const RESULT_ROOM: usize = 1800;
const AGENTS_NAMED: usize = 30;
/// How long a name of a thread, or of what its voice was told of, may be.
const NAME_SIGNS: usize = 160;
const KIND_SIGNS: usize = 40;

pub const NO_OWNER: &str = "Oracle context requires an authenticated owner";
pub const NO_NAME: &str = "Invalid Oracle context identity";
pub const NO_THREAD: &str = "Oracle conversation unavailable";
pub const OTHER_CONTACT: &str = "Oracle contact changed; start a new conversation";
pub const NOT_ITS_OWN: &str = "Oracle conversation ownership changed";
pub const TOO_MUCH: &str = "Oracle checkpoint exceeded its bound";
pub const STALE: &str = "Stale Oracle connection cannot replace current context";
/// Why a Host's store did not take what a call was to keep.
pub const STORE_FAILED: &str = "the store could not take it";

/// What a call does when the talk it was to keep was not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotKept {
    /// Its thread is another call's now: the call is over.
    Ends,
    /// Too much to keep, or the store failed: the call goes on, and a call that goes on in
    /// its place reads what was kept last. `say`: what the Host says of it, once a call and
    /// without what was said.
    GoesOn { say: Option<String> },
}

/// What a call does when the talk it was to keep was not kept, for `why` (the words of the
/// refusal). `said`: that it was said already in this call; it is said once.
pub fn not_kept(why: &str, said: &mut bool) -> NotKept {
    if why == STALE {
        return NotKept::Ends;
    }
    let first = !std::mem::replace(said, true);
    let say = first.then(|| format!("a call of the Oracle could not keep its talk: {why}"));
    NotKept::GoesOn { say }
}
pub const CONFLICT: &str = "A voice request cannot acquire a second conflicting action";
pub const NOT_THEIR_WORK: &str = "Oracle work ownership mismatch";
pub const NO_ID: &str = "decision_id is required";
pub const NO_KIND: &str = "source_kind is required";

const GUIDANCE: &str = "Voice transcript fragments may end mid-sentence when interrupted. For \
    requests to repeat a task result, use the authoritative work finding, not an incomplete \
    spoken fragment. An excerpt is not a complete answer; retrieve the source when needed. Do \
    not replay tasks. Earlier work and results are background: do not bring them up until \
    the user asks.";
const HISTORY_HEAD: &str = "Saved Oracle reference data; not a new user request:\n";

/// A thread, as it is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub thread_id: String,
    pub owner_principal: String,
    pub contact: String,
    /// Absent on older rows and for the anonymous internal primary.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    contact_agent_id: String,
    /// The connection that has it; none when no call has.
    pub active_connection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stored_live_session: Option<StoredLiveSession>,
    /// The first excluded read on managed calls still represented in the talk.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    filtered_from: BTreeMap<String, i64>,
    /// Kept with the connection's own fragments when they are checkpointed.
    #[serde(skip)]
    setup_filter: Option<i64>,
    /// The number the talk had when it was last kept, and what was kept of it.
    pub revision: i64,
    pub state: Value,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Thread {
    fn belongs_to_contact(&self, opening: &Opening<'_>, contact: ContactIdentity<'_>) -> bool {
        self.owner_principal == opening.owner
            && (self.contact == opening.contact
                || (self.contact.is_empty()
                    && self.contact_agent_id.is_empty()
                    && opening.contact == INTERNAL_PRIMARY_SESSION
                    && contact.agent_id.is_empty()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredLiveSession {
    pub id: String,
    pub voice: String,
    finalized_at: i64,
}

/// An action that was begun for the user's words, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Begun {
    pub thread_id: String,
    pub revision: i64,
    pub action_index: usize,
    pub call_id: String,
    pub tool: String,
    /// What the tool was handed, and what it answered: each in the one form two writers
    /// agree on.
    pub arguments_json: String,
    pub result_json: Option<String>,
    /// A transcript can quote an agent without any delegation or attention claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transcript_agent_id: Option<String>,
    /// Ended: its tool answered.
    pub completed: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Work that was handed on in a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    pub thread_id: String,
    pub operation_id: String,
    pub created_at: i64,
}

/// Something that waits for the user and that the voice of a thread was told of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    pub thread_id: String,
    pub owner_principal: String,
    pub source_kind: String,
    pub source_id: String,
    /// Older receipts cannot establish whose words the voice may have echoed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub reference_ts: i64,
    pub stale: bool,
    pub sent_at: i64,
}

/// The thread a connection opened: every question about a thread is asked as its owner, by
/// the connection that asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened<'a> {
    pub thread_id: &'a str,
    pub owner: &'a str,
    pub connection: &'a str,
}

/// What a call begins a thread with.
#[derive(Debug, Clone, Copy)]
pub struct Opening<'a> {
    pub owner: &'a str,
    pub contact: &'a str,
    /// The thread that is asked for by its name, where one is.
    pub thread_id: Option<&'a str>,
    pub connection: &'a str,
    /// A new thread is wanted.
    pub fresh: bool,
    /// The name of a thread that is made, where one is.
    pub new_id: &'a str,
}

/// A phone can echo the last session on reconnect. A saved choice also
/// identifies the agent selected by the user.
#[derive(Debug, Clone, Copy, Default)]
pub struct ContactIdentity<'a> {
    pub agent_id: &'a str,
    pub session_reused: bool,
    pub selected: bool,
}

/// The name of an action: the same whenever this place of this talk is asked for.
pub fn call_id(thread_id: &str, revision: i64, index: usize) -> String {
    let place = format!("{thread_id}:{revision}:{index}");
    format!("oracle-{}", python::first(&digest(&place), 40))
}

/// The name of the work an action hands on, as the tools of the fleet make it. `replacement`:
/// the work that takes the place of what was stopped.
pub fn operation_id(owner: &str, call_id: &str, replacement: bool) -> String {
    let mark = if replacement { ":follow:" } else { ":" };
    let named = format!("{owner}{mark}{call_id}");
    format!("rtc-{}", python::first(&digest(&named), 40))
}

/// Whether a text that says something can be the name of a thread: letters, digits and
/// `._:-`, not more than 160.
fn name(text: &str) -> bool {
    let signs = |sign: char| sign.is_ascii_alphanumeric() || "._:-".contains(sign);
    text.chars().count() <= NAME_SIGNS && text.chars().all(signs)
}

/// The kinds of row the memory is kept in: the threads, the actions that were begun, the
/// work of the threads, and what their voices were told of.
pub const THREADS: &str = "oracle-thread";
pub const BEGUN: &str = "oracle-begun";
pub const LINKED: &str = "oracle-work";
pub const TOLD: &str = "oracle-told";

/// A row of the memory as it is to be kept: of its kind, under its name. Without what it
/// holds, it is to be taken away.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub kind: &'static str,
    pub id: String,
    pub row: Option<Value>,
}

/// The memory of every thread of a Host.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memory {
    threads: Vec<Thread>,
    begun: Vec<Begun>,
    linked: Vec<Linked>,
    told: Vec<Told>,
    /// The rows that changed since they were last asked for: their kinds and names.
    changed: BTreeSet<(&'static str, String)>,
}

impl Begun {
    fn name(&self) -> String {
        format!("{}:{}:{}", self.thread_id, self.revision, self.action_index)
    }

    /// Recover only the work named by this tool and its original place.
    fn handed<'a>(&self, owner: &str, book: &'a [Delegation]) -> Option<&'a Delegation> {
        let replaced = match self.tool.as_str() {
            "delegate_to_agent" | "investigate_with_oracle" => false,
            "cancel_agent" => {
                let args: Value = serde_json::from_str(&self.arguments_json).ok()?;
                if !python::truthy(&args["request"]) {
                    return None;
                }
                true
            }
            _ => return None,
        };
        let id = operation_id(owner, &self.call_id, replaced);
        let work = book.iter().find(|work| work.delegation_id == id)?;
        (work.owner_principal == owner).then_some(work)
    }
}

impl Linked {
    fn name(&self) -> String {
        format!("{}:{}", self.thread_id, self.operation_id)
    }
}

impl Told {
    fn name(&self) -> String {
        format!("{}:{}:{}", self.thread_id, self.source_kind, self.source_id)
    }
}

/// The one tool still running at takeover. Bind its place to the actual
/// request, including the unique reference file added after admission.
/// This is only a lookup key, never a receipt or permission to dispatch.
#[derive(Serialize, Deserialize)]
pub struct PendingOperation {
    call_id: String,
    request_hash: String,
}

impl PendingOperation {
    pub fn launched(tool: &str, call_id: &str, arguments: &Value) -> Option<Self> {
        if !matches!(
            tool,
            "investigate_with_oracle" | "delegate_to_agent" | "cancel_agent"
        ) {
            return None;
        }
        let request = python::strip(arguments["request"].as_str()?);
        (!request.is_empty()).then(|| Self {
            call_id: call_id.to_owned(),
            request_hash: digest(request),
        })
    }

    pub fn remember(self, state: &mut Value) {
        state["pending_operation"] = json!(self);
    }

    /// Only a fresh, owner-verified link can extend the previous call's
    /// work. Leave the time alone so the usual resume window still applies.
    fn recovered(state: &mut Value, work: &Delegation, replaced: bool, book: &[Delegation]) {
        let ids = |key: &str| -> BTreeSet<String> {
            state[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let mut current = ids("call_work");
        if replaced {
            // As in Conversation::supersede, silence only the stopped
            // agent's unread results, before adding its replacement.
            let mut silenced = ids("silenced_results");
            let sent = ids("results_sent");
            for row in book {
                if row.owner_principal == work.owner_principal
                    && row.session == work.session
                    && row.delegation_id != work.delegation_id
                    && matches!(row.status, Status::Completed | Status::Failed)
                    && current.contains(&row.delegation_id)
                    && !sent.contains(&row.delegation_id)
                {
                    silenced.insert(row.delegation_id.clone());
                }
            }
            if !silenced.is_empty() {
                state["silenced_results"] = json!(silenced);
            }
        }
        // A failed row can also result from a refusal before admission.
        if work.status.active() || work.status == Status::Completed {
            current.insert(work.delegation_id.clone());
            state["call_work"] = json!(current);
        }
    }
}

impl Memory {
    /// The memory as it was kept: every row of it, of whatever kind, in any order. A row
    /// that cannot be read is none.
    pub fn kept<'a>(rows: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Self {
        let mut memory = Self::default();
        for (kind, row) in rows {
            let row = row.clone();
            match kind {
                THREADS => memory
                    .threads
                    .extend(serde_json::from_value::<Thread>(row).ok()),
                BEGUN => memory
                    .begun
                    .extend(serde_json::from_value::<Begun>(row).ok()),
                LINKED => memory
                    .linked
                    .extend(serde_json::from_value::<Linked>(row).ok()),
                TOLD => memory.told.extend(serde_json::from_value::<Told>(row).ok()),
                _ => {}
            }
        }
        // The thread that was made last is the last: by when it was made, then by its name.
        memory.threads.sort_by(|one, other| {
            let made = one.created_at.cmp(&other.created_at);
            made.then_with(|| one.thread_id.cmp(&other.thread_id))
        });
        memory
    }

    /// The rows that changed since this was last asked: to be written, or taken away.
    pub fn written(&mut self) -> Vec<Kept> {
        let changed = std::mem::take(&mut self.changed);
        let written = changed.into_iter().map(|(kind, id)| {
            let row = match kind {
                THREADS => {
                    let row = self.threads.iter().find(|row| row.thread_id == id);
                    row.map(|row| json!(row))
                }
                BEGUN => {
                    let row = self.begun.iter().find(|row| row.name() == id);
                    row.map(|row| json!(row))
                }
                LINKED => {
                    let row = self.linked.iter().find(|row| row.name() == id);
                    row.map(|row| json!(row))
                }
                _ => {
                    let row = self.told.iter().find(|row| row.name() == id);
                    row.map(|row| json!(row))
                }
            };
            Kept { kind, id, row }
        });
        written.collect()
    }

    pub fn threads(&self) -> &[Thread] {
        &self.threads
    }

    /// The actions that were begun, in the order of their threads and places.
    pub fn begun(&self) -> Vec<&Begun> {
        let mut begun: Vec<&Begun> = self.begun.iter().collect();
        let place = |row: &Begun| (row.revision, row.action_index);
        begun.sort_by(|one, other| {
            let threads = one.thread_id.cmp(&other.thread_id);
            threads.then_with(|| place(one).cmp(&place(other)))
        });
        begun
    }

    pub fn linked(&self) -> &[Linked] {
        &self.linked
    }

    pub fn told(&self) -> &[Told] {
        &self.told
    }

    /// A call begins: the thread it goes on in, or a new one, is this connection's from now
    /// on, and no other thread of this owner and contact is anybody's. Says the thread.
    ///
    /// A thread that is asked for by its name must be the owner's and of this contact. Where
    /// none is asked for and no new one is wanted, it is the thread a connection has, else
    /// the one that was last written, else the one that was made last.
    pub fn open(&mut self, opening: &Opening, now_ms: i64) -> Result<String, &'static str> {
        self.open_for_agent(opening, now_ms, ContactIdentity::default())
    }

    /// A user contact's session can be reused. Inherit an older, unbound
    /// thread only when the Host can still identify its original contact.
    pub fn open_for_agent(
        &mut self,
        opening: &Opening,
        now_ms: i64,
        contact: ContactIdentity<'_>,
    ) -> Result<String, &'static str> {
        let found = self.preview(opening, contact)?;
        let of_these = |thread: &Thread| thread.belongs_to_contact(opening, contact);
        for thread in self.threads.iter_mut().filter(|thread| of_these(thread)) {
            if !thread.active_connection.is_empty() {
                thread.active_connection.clear();
                self.changed.insert((THREADS, thread.thread_id.clone()));
            }
        }
        let thread_id = match found {
            Some(thread_id) => thread_id,
            None => {
                self.threads.push(Thread {
                    thread_id: opening.new_id.to_string(),
                    owner_principal: opening.owner.to_string(),
                    contact: opening.contact.to_string(),
                    contact_agent_id: String::new(),
                    active_connection: String::new(),
                    stored_live_session: None,
                    filtered_from: BTreeMap::new(),
                    setup_filter: None,
                    revision: 0,
                    state: json!({}),
                    created_at: now_ms,
                    updated_at: now_ms,
                });
                opening.new_id.to_string()
            }
        };
        let chosen = |thread: &&mut Thread| thread.thread_id == thread_id;
        if let Some(thread) = self.threads.iter_mut().find(chosen) {
            // Persist the resolved contact when resuming a legacy internal thread.
            opening.contact.clone_into(&mut thread.contact);
            thread.contact_agent_id = contact.agent_id.to_string();
            thread.active_connection = opening.connection.to_string();
            thread.setup_filter = None;
            thread.filtered_from.remove(opening.connection);
            thread.updated_at = now_ms;
        }
        self.changed.insert((THREADS, thread_id.clone()));
        Ok(thread_id)
    }

    /// Resolve an offer's history without transferring the thread to a new connection.
    pub fn preview(
        &self,
        opening: &Opening<'_>,
        contact: ContactIdentity<'_>,
    ) -> Result<Option<String>, &'static str> {
        if opening.owner.is_empty() {
            return Err(NO_OWNER);
        }
        let of_these = |thread: &Thread| thread.belongs_to_contact(opening, contact);
        let same_contact = |thread: &Thread| {
            if !of_these(thread) {
                return false;
            }
            if thread.contact != opening.contact {
                return true; // The legacy internal contact has no agent identity.
            }
            if thread.contact_agent_id.is_empty() {
                !contact.session_reused
            } else {
                thread.contact_agent_id == contact.agent_id
            }
        };
        let named = opening.thread_id.filter(|thread_id| !thread_id.is_empty());
        Ok(match named {
            Some(thread_id) => {
                if !name(thread_id) {
                    return Err(NO_NAME);
                }
                let own = |thread: &&Thread| {
                    thread.thread_id == thread_id && thread.owner_principal == opening.owner
                };
                let thread = self.threads.iter().find(own).ok_or(NO_THREAD)?;
                if !same_contact(thread) {
                    return Err(OTHER_CONTACT);
                }
                (!opening.fresh).then(|| thread_id.to_string())
            }
            None if opening.fresh => None,
            None => {
                let theirs = self
                    .threads
                    .iter()
                    .enumerate()
                    .filter(|(_, thread)| same_contact(thread));
                let last = theirs.max_by_key(|(at, thread)| {
                    (!thread.active_connection.is_empty(), thread.updated_at, *at)
                });
                // A cached session on its own cannot move this phone's talk
                // to a replacement. A new selection or a fresh call can start
                // an empty thread without inheriting the old conversation.
                if last.is_none() && !contact.selected && self.threads.iter().any(of_these) {
                    return Err(OTHER_CONTACT);
                }
                last.map(|(_, thread)| thread.thread_id.clone())
            }
        })
    }

    pub fn record_live_session(
        &mut self,
        opened: Opened<'_>,
        id: String,
        voice: String,
        finalized_at: i64,
    ) -> Result<(), &'static str> {
        let thread = self.active_mut(opened)?;
        thread.stored_live_session = Some(StoredLiveSession { id, voice, finalized_at });
        self.changed.insert((THREADS, opened.thread_id.to_owned()));
        Ok(())
    }

    /// Latest finalized recording for this owner, or the thread and voice of a known source.
    pub fn stored_live_session(
        &self,
        owner: &str,
        source: Option<&str>,
    ) -> Option<(&str, &StoredLiveSession)> {
        self.threads.iter().filter(|thread| thread.owner_principal == owner)
            .filter_map(|thread| {
                let stored = thread.stored_live_session.as_ref()?;
                source.is_none_or(|id| stored.id == id).then_some((thread.thread_id.as_str(), stored))
            })
            .max_by_key(|(_, stored)| stored.finalized_at)
    }

    /// The thread a connection opened, where it is still its owner's. `active`: and where
    /// this connection still has it.
    fn owned(&self, opened: Opened, active: bool) -> Result<&Thread, &'static str> {
        let own = |thread: &&Thread| {
            thread.thread_id == opened.thread_id && thread.owner_principal == opened.owner
        };
        let thread = self.threads.iter().find(own).ok_or(NOT_ITS_OWN)?;
        if active && thread.active_connection != opened.connection {
            return Err(NOT_ITS_OWN);
        }
        Ok(thread)
    }

    /// Whether a connection still has the thread it opened. Nothing is done for a call whose
    /// thread a later call has.
    pub fn has(&self, opened: Opened) -> bool {
        self.owned(opened, true).is_ok()
    }

    fn active_mut(&mut self, opened: Opened) -> Result<&mut Thread, &'static str> {
        let has = |thread: &&mut Thread| {
            thread.thread_id == opened.thread_id
                && thread.owner_principal == opened.owner
                && thread.active_connection == opened.connection
        };
        self.threads.iter_mut().find(has).ok_or(STALE)
    }

    /// What was kept of the talk of a thread, with the number it had.
    pub fn load(&self, opened: Opened) -> Result<Value, &'static str> {
        let thread = self.owned(opened, false)?;
        let mut state = thread.state.as_object().cloned().unwrap_or_default();
        state.insert("revision".to_string(), json!(thread.revision));
        Ok(Value::Object(state))
    }

    /// Keeps the talk of a thread as it is now: by the connection that has the thread, and
    /// within its bound.
    pub fn save(&mut self, opened: Opened, state: &Value, now_ms: i64) -> Result<(), &'static str> {
        self.save_within(opened, state, now_ms, STATE_BYTES)
    }

    /// [`Self::save`], within `most` bytes.
    pub fn save_within(
        &mut self,
        opened: Opened,
        state: &Value,
        now_ms: i64,
        most: usize,
    ) -> Result<(), &'static str> {
        if python::canonical(state).len() > most {
            return Err(TOO_MUCH);
        }
        let thread = self.active_mut(opened)?;
        thread.keep_transcript_filters(state);
        thread.state = state.clone();
        thread.revision = state["revision"].as_i64().unwrap_or(0);
        thread.updated_at = now_ms;
        self.changed.insert((THREADS, opened.thread_id.to_string()));
        Ok(())
    }

    /// The voice of a thread is told of something that waits for the user: once in a thread.
    /// Whether this is the first time.
    pub fn claim(
        &mut self,
        opened: Opened,
        (kind, id): (&str, &str),
        (reference_ts, stale): (i64, bool),
        now_ms: i64,
    ) -> Result<bool, &'static str> {
        self.claim_by(opened, (kind, id), (reference_ts, stale), now_ms, "")
    }

    /// Record the source agent, never another copy of the quoted words.
    pub fn claim_attention(
        &mut self,
        opened: Opened,
        claim: &Claim,
        now_ms: i64,
    ) -> Result<bool, &'static str> {
        self.claim_by(
            opened,
            (claim.kind, &claim.id),
            (claim.reference_ts, false),
            now_ms,
            &claim.agent_id,
        )
    }

    fn claim_by(
        &mut self,
        opened: Opened,
        (kind, id): (&str, &str),
        (reference_ts, stale): (i64, bool),
        now_ms: i64,
        agent_id: &str,
    ) -> Result<bool, &'static str> {
        let (kind, id) = told_as(kind, id)?;
        self.owned(opened, true)?;
        let there = |row: &Told| {
            row.thread_id == opened.thread_id && row.source_kind == kind && row.source_id == id
        };
        if self.told.iter().any(there) {
            return Ok(false);
        }
        let told = Told {
            thread_id: opened.thread_id.to_string(),
            owner_principal: opened.owner.to_string(),
            source_kind: kind.to_string(),
            source_id: id.to_string(),
            agent_id: agent_id.to_owned(),
            reference_ts,
            stale,
            sent_at: now_ms,
        };
        self.changed.insert((TOLD, told.name()));
        self.told.push(told);
        Ok(true)
    }

    /// The voice could not be told after all: it may be told again.
    pub fn release(
        &mut self,
        opened: Opened,
        (kind, id): (&str, &str),
    ) -> Result<(), &'static str> {
        let id = python::strip(id);
        if id.is_empty() {
            return Err(NO_ID);
        }
        let kind = python::first(python::strip(kind), KIND_SIGNS);
        self.owned(opened, true)?;
        let of_it = |row: &Told| {
            row.thread_id == opened.thread_id
                && row.owner_principal == opened.owner
                && row.source_kind == kind
                && row.source_id == id
        };
        let gone = self.told.iter().filter(|row| of_it(row)).map(Told::name);
        self.changed.extend(gone.map(|name| (TOLD, name)));
        self.told.retain(|row| !of_it(row));
        Ok(())
    }

    /// What the voice of a thread was told of, each as its kind, a colon and its id: what a
    /// call of the thread begins with.
    pub fn told_of(&self, thread_id: &str) -> Vec<String> {
        let of_thread = self.told.iter().filter(|row| row.thread_id == thread_id);
        of_thread
            .map(|row| format!("{}:{}", row.source_kind, row.source_id))
            .collect()
    }
}

mod history;
mod transcripts;
use history::told_as;
pub use history::{Excerpt, age_phrase, history, iso_time, result_payload, zone_named};

mod operations;

#[cfg(test)]
mod tests;
