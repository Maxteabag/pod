//! One read-only helper for calls and dictated messages.
//!
//! It is shown the words as they come and asks the Host to look things up ([`tools`]); what it
//! made of them is a brief ([`crate::live_agent::brief`]) for the agent that answers. It only
//! reads: nothing here writes, sends or starts anything, and the agent itself is not told of it.
//! The call never waits for it either. Whoever sends the words takes what is there
//! ([`Utterance::claim`]), and where there is no helper, or a slow or broken one, there is
//! nothing to take.
//!
//! Whose model it is stands in [`helper`]; how it is asked in [`mind`] and [`runner`]. The calls
//! that have one are in [`calls`], what an app asks of them in [`routes`], whether there is to be
//! one in [`settings`], and what goes with the user's words when they are sent in [`sent`].
mod calls;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod calls_tests;
mod helper;
mod mind;
mod routes;
mod runner;
mod sent;
mod settings;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
mod tools;

pub(crate) use calls::Calls;
pub(crate) use routes::routes;
pub(crate) use sent::{checked, own_app, taken};

use crate::edge::App;
use crate::fleet::{AgentBinding, AgentRecord, Member};
use crate::live_agent::Stream;
use crate::live_agent::brief::{Brief, Reading, Status};
use crate::live_agent::inspector::Segment;
use crate::once::Reader;
use clarp_actor::conversation::Which;
use helper::Helper;
use mind::{Mind, View};
use runner::Limits;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::watch;

/// How much of the conversation it is shown to begin with: so many rows, and so many bytes of
/// each text. It is told what is left out, and can recall the rest.
const ROWS: usize = 40;
const TEXT: usize = 4_000;

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The helper of one agent for one call.
pub(crate) struct Thinker {
    agent_id: String,
    conversation_id: String,
    cwd: String,
    /// The agent's own tool, and the provider of its own that it is bound to.
    provider: (String, Option<AgentBinding>),
    helper: Helper,
    mind: tokio::sync::Mutex<Mind>,
    limits: Limits,
    /// How many utterances there were.
    spoken: AtomicU64,
    newest: Mutex<Option<Arc<Utterance>>>,
    ended: AtomicBool,
    /// How often there was something new for the user to see.
    changes: watch::Sender<u64>,
}

impl Thinker {
    /// The helper for this agent, or why it has none.
    async fn open(
        app: &App,
        record: &AgentRecord,
        scope: settings::Scope,
    ) -> Result<Arc<Self>, String> {
        let helper = helper::of(app, record)?;
        let reader = Reader::of(&helper.backend, helper.binding.clone())
            .await
            .map_err(|why| why.words())?;
        let mut limits = Limits::default();
        if scope == settings::Scope::VoiceMessage {
            // There is no next turn to keep warm after a send or cancellation.
            limits.lingers = Duration::ZERO;
        }
        Ok(Self::with(record, helper, reader, limits))
    }

    fn with(record: &AgentRecord, helper: Helper, reader: Reader, limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            agent_id: record.agent_id.clone(),
            conversation_id: record.conversation_id.clone(),
            cwd: record.cwd.clone(),
            provider: provider(record),
            mind: tokio::sync::Mutex::new(Mind::new(helper.clone(), reader)),
            helper,
            limits,
            spoken: AtomicU64::new(0),
            newest: Mutex::default(),
            ended: AtomicBool::new(false),
            changes: watch::Sender::new(0),
        })
    }

    /// Tells when there is something new for the user to see.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }

    /// Whether the agent is still the one the helper was chosen for, or why it is not.
    pub fn fits(&self, app: &App) -> Result<(), String> {
        self.agent(app).map(|_| ())
    }

    /// Whether what was found may be told to this agent: it is the same, in the same conversation
    /// and folder and with the same provider. Its model may have changed.
    pub fn is_for(&self, app: &App, record: &AgentRecord) -> bool {
        record.agent_id == self.agent_id
            && record.conversation_id == self.conversation_id
            && record.cwd == self.cwd
            && provider(record) == self.provider
            && record.org_id.is_none()
            && helper::permitted(app).is_ok()
    }

    /// Whose model it is, for the user to see.
    pub fn helper(&self) -> &Helper {
        &self.helper
    }

    /// Has the model at hand before the first words.
    pub async fn begin(&self, app: &App) -> Result<(), String> {
        let member = self.agent(app)?;
        let view = self.view(app, &member).await?;
        let mut mind = self.mind.lock().await;
        let begun = mind.begin(app, &view, self.limits.answer).await;
        drop(mind);
        self.settle();
        begun
    }

    /// Begins to listen to new words. Those before them are over.
    pub fn utterance(&self) -> Arc<Utterance> {
        let next = Arc::new(Utterance {
            number: self.spoken.fetch_add(1, Ordering::Relaxed) + 1,
            heard: Mutex::default(),
            closed: watch::Sender::new(false),
            ready: Mutex::default(),
            claimed: OnceLock::new(),
        });
        if let Some(before) = lock(&self.newest).replace(next.clone()) {
            before.close();
        }
        if self.ended.load(Ordering::Acquire) {
            next.close();
        }
        next
    }

    /// Takes in the words so far, numbered as they were said: the settled pieces that are new or
    /// were written again, and the end that may still change. `false` where newer ones came
    /// before, or nobody listens any more: then nothing changes.
    pub fn hear(
        self: &Arc<Self>,
        app: &App,
        utterance: &Arc<Utterance>,
        revision: u64,
        unsettled: &str,
        segments: Vec<Segment>,
    ) -> bool {
        let mut heard = lock(&utterance.heard);
        if utterance.is_closed() || !heard.stream.offer(revision, unsettled, ()) {
            return false;
        }
        let segments = segments.into_iter().map(|segment| (segment.seq, segment));
        heard.segments.extend(segments);
        if heard.brief.reading.is_some() || !heard.brief.receipts.is_empty() {
            // Preserve the latest preview alongside the older evidence, without
            // rebuilding all the receipts for each word.
            let words = heard.words();
            if let Some(ready) = lock(&utterance.ready).as_mut() {
                ready["revision"] = revision.into();
                ready["words"] = words.into();
            }
        }
        if !std::mem::replace(&mut heard.thinking, true) {
            drop(heard);
            tokio::spawn(runner::drive(app.clone(), self.clone(), utterance.clone()));
        }
        true
    }

    /// The call is over.
    pub fn end(&self) {
        self.ended.store(true, Ordering::Release);
        if let Some(newest) = lock(&self.newest).take() {
            newest.close();
        }
        self.settle();
    }

    /// Ends the model's process when the call is over. While it is being asked, the one who asks
    /// does this after.
    fn settle(&self) {
        if self.ended.load(Ordering::Acquire)
            && let Ok(mut mind) = self.mind.try_lock()
        {
            mind.rest();
        }
    }

    /// The agent, where it is still the one the helper was chosen for: another provider, folder
    /// or conversation needs another helper.
    fn agent(&self, app: &App) -> Result<Arc<Member>, String> {
        let directory = app.fleet.directory();
        let member = directory
            .members
            .iter()
            .find(|member| member.record.agent_id == self.agent_id)
            .filter(|member| {
                let record = &member.record;
                record.archived_at_ms.is_none()
                    && record.deleted_at_ms.is_none()
                    && member.agent.view().status.moved.is_none()
                    && record.conversation_id == self.conversation_id
                    && record.cwd == self.cwd
            })
            .ok_or("the agent is not what it was when the call began")?;
        if provider(&member.record) != self.provider
            || helper::of(app, &member.record).as_ref() != Ok(&self.helper)
        {
            return Err("the agent's model is not what it was when the call began".to_owned());
        }
        Ok(member.clone())
    }

    /// What there is to tell but the words.
    async fn view(&self, app: &App, member: &Member) -> Result<View, String> {
        let record = &member.record;
        let page = member
            .agent
            .tail(ROWS, Which::WithoutAutomatedOrCoordination)
            .await
            .map_err(|why| why.0)?;
        let mut conversation = Vec::new();
        if page.has_more {
            conversation.push(json!({"earlier_messages": "left out here; recall finds them"}));
        }
        for exchange in crate::proactive::exchanges::pair(&page.entries) {
            let at = crate::wire::iso(exchange.ts_ms);
            conversation.push(json!({"at": at, "user": beginning(&exchange.user)}));
            let reply = exchange.reply();
            if !reply.is_empty() {
                conversation.push(json!({"to": at, "agent": beginning(&reply)}));
            }
        }
        Ok(View {
            agent: json!({"name": record.persona, "folder": record.cwd}),
            conversation,
            now: crate::wire::iso(app.clock.now_ms()),
            ..View::default()
        })
    }
}

/// The tool of an agent, and the provider of its own that it is bound to. A binding that cannot
/// be used is as none here: such an agent has no helper.
fn provider(record: &AgentRecord) -> (String, Option<AgentBinding>) {
    let own = clarp_backend::canonical_id(record.backend.trim()).to_owned();
    (own, record.binding().ok().flatten())
}

/// A text of the conversation, cut where it says so.
fn beginning(text: &str) -> String {
    match text.char_indices().map(|(at, _)| at).find(|at| *at >= TEXT) {
        None => text.to_owned(),
        Some(end) => format!(
            "{} [CUT: {end} of {} bytes; recall has the rest]",
            &text[..end],
            text.len()
        ),
    }
}

#[derive(Default)]
struct Heard {
    stream: Stream<()>,
    segments: BTreeMap<u32, Segment>,
    brief: Brief,
    /// The exact input to each lookup or reading, even if the preview has since changed.
    evidence: BTreeMap<u64, String>,
    /// The model is being asked, or what it wanted is being looked up.
    thinking: bool,
}

impl Heard {
    /// All that was said, as it is known now.
    fn words(&self) -> String {
        Self::joined(self.segments.values(), &self.stream.unsettled)
    }

    fn joined<'a>(segments: impl Iterator<Item = &'a Segment>, unsettled: &'a str) -> String {
        let settled = segments.map(|segment| segment.text.trim());
        let words = settled.chain([unsettled.trim()]);
        words
            .filter(|words| !words.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// How many bytes the results hold.
    fn found(&self) -> usize {
        let results = self.brief.receipts.iter();
        results.map(|receipt| receipt.result.len()).sum()
    }
}

/// What the user says until it is sent, and what was made of it.
pub(crate) struct Utterance {
    number: u64,
    heard: Mutex<Heard>,
    /// The words were sent, or others began.
    closed: watch::Sender<bool>,
    // Only the handoff lives behind this lock. The reader prepares it
    // before swapping it in. Neither inspection nor model work holds it.
    ready: Mutex<Option<Value>>,
    claimed: OnceLock<Option<Value>>,
}

impl Utterance {
    /// The words are sent: what is known now, for the agent that answers them, or `None` where
    /// nothing is. It never waits, and gives the same however often it is asked.
    pub fn claim(&self) -> Option<Value> {
        let taken = self.claimed.get_or_init(|| {
            self.close();
            lock(&self.ready).take()
        });
        taken.clone()
    }

    /// Called under the writer's heard lock, before a result is visible
    /// in the timeline. A send racing publication takes one complete version.
    fn publish(&self, heard: &Heard) {
        let mut next = heard.brief.snapshot(heard.stream.revision);
        next["words"] = heard.words().into();
        next["read"] = heard
            .evidence
            .iter()
            .map(|(revision, words)| json!({"revision": revision, "words": words}))
            .collect();
        let previous = {
            let mut ready = lock(&self.ready);
            if self.is_closed() {
                return;
            }
            ready.replace(next)
        };
        drop(previous);
    }

    /// In short, what goes on, without a word of what was said or found: the names of the tools
    /// that look something up now, and how much there is to look into.
    pub fn status(&self) -> Value {
        let heard = lock(&self.heard);
        let running = heard.brief.receipts.iter();
        let looking: Vec<&str> = running
            .filter(|receipt| receipt.status == Status::Running)
            .map(|receipt| receipt.kind.as_str())
            .collect();
        let status = match (looking.is_empty(), heard.thinking) {
            (false, _) => "looking_up",
            (true, true) => "thinking",
            (true, false) => "idle",
        };
        json!({
            "status": status, "looking_up": looking, "revision": heard.stream.revision,
            "checks": heard.brief.checks.len(), "receipts": heard.brief.receipts.len(),
        })
    }

    /// Everything, for the user to look into.
    pub fn inspect(&self) -> Value {
        let heard = lock(&self.heard);
        let segments: Vec<&Segment> = heard.segments.values().collect();
        json!({
            "revision": heard.stream.revision, "segments": segments,
            "unsettled": heard.stream.unsettled, "thinking": heard.thinking,
            "checks": heard.brief.checks, "receipts": heard.brief.receipts,
            "reading": heard.brief.reading,
        })
    }

    fn close(&self) {
        self.closed.send_replace(true);
    }

    fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// Returns when the words have been sent for so long.
    async fn sent(&self, since: Duration) {
        // The sender is this utterance's own.
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
        if !since.is_zero() {
            tokio::time::sleep(since).await;
        }
    }

    /// What to ask about now: `Some(Some(_))` for newer words, `Some(None)` for the same ones
    /// again, where there is `more` to ask about them. `None` when the thinking is over.
    fn next(&self, more: bool) -> Option<Option<u64>> {
        let mut heard = lock(&self.heard);
        let next = match (self.is_closed(), heard.stream.take()) {
            (true, _) => None,
            (false, Some((revision, ()))) => Some(Some(revision)),
            (false, None) => more.then_some(None),
        };
        heard.thinking = next.is_some();
        next
    }

    /// The words as they are now.
    fn shown(&self) -> (Vec<Segment>, String) {
        let heard = lock(&self.heard);
        let segments = heard.segments.values().cloned().collect();
        (segments, heard.stream.unsettled.clone())
    }

    /// Puts the newest words, and all that was made of them, in what is told. Their number, where
    /// nobody had taken them yet.
    fn show(&self, view: &mut View) -> Option<u64> {
        let mut heard = lock(&self.heard);
        view.utterance = self.number;
        view.segments = heard.segments.values().cloned().collect();
        view.unsettled.clone_from(&heard.stream.unsettled);
        view.reading.clone_from(&heard.brief.reading);
        view.receipts.clone_from(&heard.brief.receipts);
        heard.stream.take().map(|(revision, ())| revision)
    }

    /// Takes over what the model made of the words, where it rests on what was looked up.
    fn adopt(&self, reading: Reading) -> Result<(), String> {
        let mut heard = lock(&self.heard);
        let receipts = &heard.brief.receipts;
        let is_there = |id: &&String| {
            let mut receipts = receipts.iter();
            receipts.any(|receipt| receipt.id == **id && receipt.status != Status::Running)
        };
        let made_up: Vec<&String> = reading.cite.iter().filter(|id| !is_there(id)).collect();
        if !made_up.is_empty() {
            return Err(format!(
                "your last reading was not taken: this utterance has no results {made_up:?}"
            ));
        }
        heard.brief.reading = Some(reading);
        self.publish(&heard);
        Ok(())
    }
}
