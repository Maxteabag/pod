//! Observe committed messages of awake agents outside the send path.
//! Capture and decision checks share a transcript cursor but run independently.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_actor::conversation::{Page, Versioned, Which};
use clarp_intentions::model::IngressCapture;
use clarp_intentions::store::capture_batch_at;
use clarp_intentions::text::agent_message_asks_question;
use clarp_kernel::conversation::Entry;
use tokio::sync::mpsc;

use super::decision_catcher;
use super::janitor::{self, Capture, Row, context};
use crate::edge::App;
use crate::features::inbox::{self, Inbox, Signal};
use crate::fleet::Member;

/// Number of committed rows read per page by the out-of-band intentions observer.
const OBSERVER_PAGE: usize = 64;
/// Maximum recently seen message keys retained by the observer for idempotent dedup.
const OBSERVER_SEEN_MAX: usize = 2_048;

#[derive(Debug, Default)]
struct ObserverCursor {
    revision: u64,
    begins_after: u64,
    last_agent_message_was_question: bool,
    // Only Decision Catcher needs the last reply of the main turn.
    pending_decision: Option<(u64, Row)>,
    media: MediaTurns,
    conversation: String,
}

// The transcript can advance over several pages, debounce windows and fork
// completions before the answer arrives. Only the owning turn can release it.
#[derive(Debug, Default)]
struct MediaTurns(HashMap<Option<u64>, Vec<Row>>);

impl MediaTurns {
    fn push(&mut self, turn: Option<u64>, row: Row) -> Option<Capture> {
        // Current messages always carry a journal turn. For an unnumbered
        // legacy prompt, only bind it when an actual reply arrives.
        if !row.user
            && !row.is_note
            && !row.text.trim().is_empty()
            && let Some(turn) = turn
            && !self.0.contains_key(&Some(turn))
            && let Some(held) = self.0.remove(&None)
        {
            self.0.insert(Some(turn), held);
        }
        if row.user && context::has_attachment(&row.text) {
            self.0.entry(turn).or_default().push(row);
        } else if let Some(held) = self.0.get_mut(&turn) {
            if !row.text.trim().is_empty() {
                held.push(row);
            }
        } else {
            return Some(Capture::Single(row));
        }
        None
    }

    fn settle(&mut self, turn: u64) -> Option<Capture> {
        self.0.remove(&Some(turn)).map(Capture::Settled)
    }
}

#[derive(Default)]
struct SeenMessageIds {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl SeenMessageIds {
    fn insert(&mut self, id: String) -> bool {
        if !self.set.insert(id.clone()) {
            return false;
        }
        self.order.push_back(id);
        while self.order.len() > OBSERVER_SEEN_MAX {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        true
    }
}

/// Computes the highest safe revision to advance the observer cursor to without skipping
/// still-streaming (`live`) replies before they commit to the log.
fn next_cursor_revision(current: u64, page: &Page) -> u64 {
    if let Some(first_live) = page
        .entries
        .iter()
        .filter(|entry| entry.live)
        .map(|entry| entry.revision)
        .min()
    {
        let committed_before_live = page
            .entries
            .iter()
            .filter(|entry| !entry.live && entry.revision < first_live)
            .map(|entry| entry.revision)
            .max()
            .unwrap_or(0);
        current.max(committed_before_live)
    } else {
        current.max(page.latest_revision)
    }
}

/// Starts the out-of-band intentions observer task: committed human messages of awake agents
/// are classified off the async runtime and captured into `items.json`.
pub(super) fn start(app: &App, legacy: bool) -> Inbox {
    let started_ms = app.clock.now_ms();
    let (sender, inbox, overflowed) = inbox::channel();
    let observer = Observer::new(app.clone(), started_ms, legacy);
    tokio::spawn(observer.run(inbox, overflowed));
    sender
}

struct Observer {
    app: App,
    started_ms: i64,
    cursors: HashMap<String, ObserverCursor>,
    seen: SeenMessageIds,
    legacy: bool,
    chats: HashMap<String, mpsc::UnboundedSender<Capture>>,
}

impl Observer {
    fn new(app: App, started_ms: i64, legacy: bool) -> Self {
        Self {
            app,
            started_ms,
            cursors: HashMap::new(),
            seen: SeenMessageIds::default(),
            legacy,
            chats: HashMap::new(),
        }
    }

    async fn run(mut self, mut signals: mpsc::Receiver<Signal>, overflowed: Arc<AtomicBool>) {
        let mut dirty: HashSet<String> = HashSet::new();
        let mut sweep_all = false;
        loop {
            let Some(signal) = signals.recv().await else {
                return;
            };
            Self::note(signal, &mut dirty, &mut sweep_all);
            // Coalesce any immediately queued signals before reading conversations.
            while let Ok(signal) = signals.try_recv() {
                Self::note(signal, &mut dirty, &mut sweep_all);
            }
            if overflowed.swap(false, Ordering::Relaxed) {
                sweep_all = true;
            }
            if std::mem::take(&mut sweep_all) {
                self.enqueue_awake_behind(&mut dirty);
            }
            if dirty.is_empty() {
                continue;
            }
            let pending: Vec<String> = dirty.drain().collect();
            let mut captures: Vec<IngressCapture> = Vec::new();
            for agent_id in pending {
                self.observe_agent(&agent_id, &mut captures).await;
            }
            if !captures.is_empty()
                && super::super::package_control::runtime_config(&self.app, "intentions", "capture")
                    .is_some()
            {
                let root = super::root(&self.app);
                let _ =
                    tokio::task::spawn_blocking(move || capture_batch_at(&root, &captures)).await;
            }
        }
    }

    fn note(signal: Signal, dirty: &mut HashSet<String>, sweep_all: &mut bool) {
        match signal {
            Signal::Dirty(agent_id) => {
                dirty.insert(agent_id);
            }
            Signal::Lagged => *sweep_all = true,
        }
    }

    /// After missed events, marks only already-awake non-dormant agents whose head moved
    /// past our cursor. Never wakes dormant or archived agents.
    fn enqueue_awake_behind(&self, dirty: &mut HashSet<String>) {
        let directory = self.app.fleet.directory();
        for member in &directory.members {
            if member.record.deleted_at_ms.is_some()
                || member.record.archived_at_ms.is_some()
                || member.record.is_janitor
                || member.record.is_oracle_internal
                || member.agent.is_dormant()
            {
                continue;
            }
            let view = member.agent.view();
            if view.status.moved.is_some() {
                continue;
            }
            let head = view.status.head_revision;
            if head > 0
                && self
                    .cursors
                    .get(&member.record.agent_id)
                    .is_none_or(|cursor| cursor.revision < head)
            {
                dirty.insert(member.record.agent_id.clone());
            }
        }
    }

    async fn observe_agent(&mut self, agent_id: &str, captures: &mut Vec<IngressCapture>) {
        let member = {
            let directory = self.app.fleet.directory();
            directory.anyone(agent_id).cloned()
        };
        let Some(member) = member else {
            self.cursors.remove(agent_id);
            self.chats.remove(agent_id);
            return;
        };
        if member.record.deleted_at_ms.is_some()
            || member.record.archived_at_ms.is_some()
            || member.record.is_janitor
            || member.record.is_oracle_internal
            || member.agent.is_dormant()
            || member.agent.view().status.moved.is_some()
        {
            return;
        }

        let which = Which::WithoutAutomatedOrCoordination;
        let mut cursor = match self.cursors.remove(agent_id) {
            Some(existing) if existing.conversation == member.record.conversation_id => existing,
            _ => {
                let Ok(page) = member.agent.tail(OBSERVER_PAGE, which).await else {
                    return;
                };
                let mut fresh = ObserverCursor {
                    revision: 0,
                    begins_after: page.begins_after,
                    last_agent_message_was_question: false,
                    conversation: member.record.conversation_id.clone(),
                    ..Default::default()
                };
                self.process_entries(&member, &page.entries, &mut fresh, captures);
                fresh.revision = next_cursor_revision(0, &page);
                self.emit_settled(&member, &mut fresh);
                self.cursors.insert(agent_id.to_string(), fresh);
                return;
            }
        };

        loop {
            let since = cursor.revision;
            let Ok(page) = member.agent.after(since, OBSERVER_PAGE, which).await else {
                break;
            };
            if page.begins_after != cursor.begins_after || since > page.head_revision {
                let Ok(tail_page) = member.agent.tail(OBSERVER_PAGE, which).await else {
                    break;
                };
                cursor = ObserverCursor {
                    revision: 0,
                    begins_after: tail_page.begins_after,
                    last_agent_message_was_question: false,
                    conversation: member.record.conversation_id.clone(),
                    ..Default::default()
                };
                self.process_entries(&member, &tail_page.entries, &mut cursor, captures);
                cursor.revision = next_cursor_revision(0, &tail_page);
                break;
            }
            self.process_entries(&member, &page.entries, &mut cursor, captures);
            let next_rev = next_cursor_revision(since, &page);
            cursor.revision = next_rev;
            cursor.begins_after = page.begins_after;
            if !page.has_more || next_rev <= since {
                break;
            }
        }
        self.emit_settled(&member, &mut cursor);
        self.cursors.insert(agent_id.to_string(), cursor);
    }

    fn queue(&mut self, agent_id: &str, row: Capture) {
        let sender = self.chats.entry(agent_id.to_owned()).or_insert_with(|| {
            let (send, receive) = mpsc::unbounded_channel();
            tokio::spawn(janitor::run_chat(
                self.app.clone(),
                agent_id.to_owned(),
                receive,
            ));
            send
        });
        let _ = sender.send(row);
    }

    fn emit_settled(&mut self, member: &Member, cursor: &mut ObserverCursor) {
        let view = member.agent.view();
        // If the closing row was filtered out, only trust the last settled
        // turn once the cursor includes every committed row in this view.
        if cursor.revision >= view.status.head_revision
            && let Some(last) = &view.status.last
            && let Some(batch) = cursor.media.settle(last.id.0)
        {
            self.queue(&member.record.agent_id, batch);
        }
        if let Some((turn, row)) = cursor.pending_decision.take() {
            if view
                .status
                .live
                .as_ref()
                .is_some_and(|live| live.turn.0 == turn)
            {
                cursor.pending_decision = Some((turn, row));
            } else if view
                .status
                .last
                .as_ref()
                .is_some_and(|last| last.id.0 == turn)
            {
                decision_catcher::schedule(&self.app, &member.record.agent_id, &row, turn);
            }
        }
    }

    fn process_entries(
        &mut self,
        member: &Member,
        entries: &[Versioned],
        cursor: &mut ObserverCursor,
        captures: &mut Vec<IngressCapture>,
    ) {
        let owner_name = if member.record.persona.is_empty() {
            member.record.session.clone()
        } else {
            member.record.persona.clone()
        };
        for version in entries {
            if version.live {
                continue;
            }
            match &version.entry {
                Entry::Reply(reply) => {
                    cursor.last_agent_message_was_question =
                        agent_message_asks_question(&reply.text);
                    let agent = &member.record.agent_id;
                    if version.coordination.is_some()
                        || version.ts_ms < self.started_ms
                        || !self.seen.insert(format!("{agent}:reply:{}", reply.id))
                    {
                        continue;
                    }
                    let row = Row {
                        conversation: cursor.conversation.clone(),
                        id: reply.id.clone(),
                        text: reply.text.clone(),
                        at_ms: version.ts_ms,
                        user: false,
                        is_note: false,
                    };
                    // Forks commit under their own turn number. The main turn's
                    // status.last may never name that turn. Send every committed
                    // reply through the chat FIFO, in order with its user message.
                    let view = member.agent.view();
                    if view
                        .status
                        .live
                        .as_ref()
                        .is_some_and(|live| live.turn.0 == reply.turn)
                        || view
                            .status
                            .last
                            .as_ref()
                            .is_some_and(|last| last.id.0 == reply.turn)
                    {
                        cursor.pending_decision = Some((reply.turn, row.clone()));
                    }
                    if !self.legacy
                        && let Some(batch) = cursor.media.push(Some(reply.turn), row)
                    {
                        self.queue(agent, batch);
                    }
                }
                Entry::Note(note) => {
                    // tell-user is committed and visible immediately, even during
                    // coordination. It neither replaces a pending final reply nor
                    // triggers Decision Catcher.
                    cursor.last_agent_message_was_question =
                        agent_message_asks_question(&note.text);
                    let agent = &member.record.agent_id;
                    if !self.legacy
                        && version.ts_ms >= self.started_ms
                        && self.seen.insert(format!("{agent}:note:{}", note.id))
                        && let Some(batch) = cursor.media.push(
                            Some(note.turn),
                            Row::note(note, &cursor.conversation, version.ts_ms),
                        )
                    {
                        self.queue(agent, batch);
                    }
                }
                Entry::Imported(imported) if imported.row["role"] == "assistant" => {
                    cursor.last_agent_message_was_question = imported.row["text"]
                        .as_str()
                        .is_some_and(agent_message_asks_question);
                }
                Entry::Message(message) => {
                    if version.coordination.is_some()
                        || message.unminted
                        || message.sender.is_some()
                        || !message.origin.is_user_send()
                    {
                        continue;
                    }
                    let message_id = if !message.told_id().is_empty() {
                        message.told_id().to_string()
                    } else {
                        message.id.clone()
                    };
                    let seen_key = format!("{}:{message_id}", member.record.agent_id);
                    if !self.seen.insert(seen_key) {
                        continue;
                    }
                    let last_was_question = cursor.last_agent_message_was_question;
                    cursor.last_agent_message_was_question = false;
                    if version.ts_ms < self.started_ms {
                        continue;
                    }
                    if !self.legacy {
                        let turn = version
                            .read_into
                            .as_ref()
                            .map(|into| into.turn)
                            .or(version.turn_number);
                        if let Some(batch) = cursor.media.push(
                            turn,
                            Row {
                                text: message.text.clone(),
                                id: message_id,
                                at_ms: version.ts_ms,
                                user: true,
                                is_note: false,
                                conversation: member.record.conversation_id.clone(),
                            },
                        ) {
                            self.queue(&member.record.agent_id, batch);
                        }
                        continue;
                    }
                    captures.push(IngressCapture {
                        text: message.text.clone(),
                        session: member.record.session.clone(),
                        owner_name: owner_name.clone(),
                        message_id,
                        timestamp_ms: version.ts_ms,
                        is_human_user: true,
                        last_agent_message_was_question: last_was_question,
                    });
                }
                _ => {}
            }
        }
        // The end can revise a previously seen row, including the original
        // message on failure with no reply. Read it independently of dedup.
        for end in entries
            .iter()
            .filter(|v| !v.live)
            .filter_map(|v| v.turn.as_ref())
        {
            if let Some(batch) = cursor.media.settle(end.turn) {
                self.queue(&member.record.agent_id, batch);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn media_is_only_released_by_its_own_end_even_without_a_reply() {
        let mut media = MediaTurns::default();
        let ask = Row {
            id: "ask".into(),
            conversation: "chat".into(),
            text: "What is this? [attached image]".into(),
            user: true,
            is_note: false,
            at_ms: 1,
        };
        assert!(media.push(Some(7), ask.clone()).is_none());
        assert!(media.settle(8).is_none());
        let Some(Capture::Settled(rows)) = media.settle(7) else {
            panic!("lost question")
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, ask.id);
        assert!(media.settle(7).is_none());
    }

    #[test]
    fn seen_message_ids_dedups_and_evicts_oldest_beyond_cap() {
        let mut seen = SeenMessageIds::default();
        assert!(seen.insert("k-0".to_string()));
        assert!(!seen.insert("k-0".to_string()));
        for i in 1..=OBSERVER_SEEN_MAX {
            assert!(seen.insert(format!("k-{i}")));
        }
        assert_eq!(seen.set.len(), OBSERVER_SEEN_MAX);
        assert!(
            seen.insert("k-0".to_string()),
            "oldest entry should have been evicted once cap exceeded"
        );
    }
}
