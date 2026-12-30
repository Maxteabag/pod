//! Observe committed messages of awake agents outside the send path.
//! Capture and decision checks share a transcript cursor but run independently.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clarp_actor::conversation::{Page, Versioned, Which};
use clarp_kernel::conversation::Entry;
use tokio::sync::mpsc;

use super::decision_catcher::{self, made, open_cards};
use super::janitor::{self, Row};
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
    /// The turns with a reply or a note the Decision Catcher is still to be told of.
    unsettled: HashSet<u64>,
    /// The user said something the Decision Catcher may have to hold against the open cards.
    spoke: bool,
    /// The queue as it was last looked through for words of the user's.
    queue_revision: u64,
    conversation: String,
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

/// Starts the out-of-band intentions observer task: committed human messages and replies
/// of awake agents are forwarded to the real Pod-Agent Intentions Janitor and Decision Catcher.
pub(super) fn start(app: &App) -> Inbox {
    let started_ms = app.clock.now_ms();
    let (sender, inbox, overflowed) = inbox::channel();
    let observer = Observer::new(app.clone(), started_ms);
    tokio::spawn(observer.run(inbox, overflowed));
    sender
}

fn form_key(member: &Member, form: &str) -> String {
    format!("{}:form:{form}", member.record.agent_id)
}

fn spoke_key(member: &Member, message: &str) -> String {
    format!("{}:spoke:{message}", member.record.agent_id)
}

struct Observer {
    app: App,
    started_ms: i64,
    cursors: HashMap<String, ObserverCursor>,
    seen: SeenMessageIds,
    chats: HashMap<String, mpsc::UnboundedSender<Row>>,
    catchers: HashMap<String, mpsc::UnboundedSender<()>>,
}

impl Observer {
    fn new(app: App, started_ms: i64) -> Self {
        Self {
            app,
            started_ms,
            cursors: HashMap::new(),
            seen: SeenMessageIds::default(),
            chats: HashMap::new(),
            catchers: HashMap::new(),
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
            for agent_id in pending {
                self.observe_agent(&agent_id).await;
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
    /// past our cursor or who made a form. Never wakes dormant or archived agents.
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
            let behind = head > 0
                && self
                    .cursors
                    .get(&member.record.agent_id)
                    .is_none_or(|cursor| cursor.revision < head);
            let now = self.app.clock.now_ms();
            let form_missed = || {
                made::new_forms(&view, self.started_ms, now)
                    .iter()
                    .any(|form| !self.seen.set.contains(&form_key(member, &form.artifact_id)))
            };
            if behind || form_missed() {
                dirty.insert(member.record.agent_id.clone());
            }
        }
    }

    async fn observe_agent(&mut self, agent_id: &str) {
        let member = {
            let directory = self.app.fleet.directory();
            directory.anyone(agent_id).cloned()
        };
        let Some(member) = member else {
            self.cursors.remove(agent_id);
            self.chats.remove(agent_id);
            self.catchers.remove(agent_id);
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
                    conversation: member.record.conversation_id.clone(),
                    ..Default::default()
                };
                self.process_entries(&member, &page.entries, &mut fresh);
                fresh.revision = next_cursor_revision(0, &page);
                self.hear_waiting(&member, &mut fresh).await;
                self.hand_over_settled(&member, &mut fresh);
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
                    conversation: member.record.conversation_id.clone(),
                    ..Default::default()
                };
                self.process_entries(&member, &tail_page.entries, &mut cursor);
                cursor.revision = next_cursor_revision(0, &tail_page);
                break;
            }
            self.process_entries(&member, &page.entries, &mut cursor);
            let next_rev = next_cursor_revision(since, &page);
            cursor.revision = next_rev;
            cursor.begins_after = page.begins_after;
            if !page.has_more || next_rev <= since {
                break;
            }
        }
        self.hear_waiting(&member, &mut cursor).await;
        self.hand_over_settled(&member, &mut cursor);
        self.cursors.insert(agent_id.to_string(), cursor);
    }

    fn queue(&mut self, agent_id: &str, row: Row) {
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

    /// What the user says to an agent that is busy has no row until a turn reads it.
    async fn hear_waiting(&mut self, member: &Member, cursor: &mut ObserverCursor) {
        let view = member.agent.view();
        if view.status.queue_depth == 0 || view.status.queue_revision == cursor.queue_revision {
            return;
        }
        let Ok((waiting, queue)) = member.agent.queue().await else {
            return;
        };
        cursor.queue_revision = queue.revision;
        for one in waiting.iter().filter(|one| one.origin.is_user_send()) {
            if one.accepted_at_ms >= self.started_ms {
                cursor.spoke |= self.seen.insert(spoke_key(member, &one.message_id));
            }
        }
    }

    /// Tells the chat's Decision Catcher when turns that said something are over, of each form
    /// that was made, in a turn or outside of any, and when the user spoke with a card open.
    fn hand_over_settled(&mut self, member: &Member, cursor: &mut ObserverCursor) {
        let view = member.agent.view();
        let mut form_made = false;
        for form in made::new_forms(&view, self.started_ms, self.app.clock.now_ms()) {
            form_made |= self.seen.insert(form_key(member, &form.artifact_id));
        }
        let running = view.status.live.as_ref().map(|live| live.turn.0);
        let told = cursor.unsettled.len();
        cursor.unsettled.retain(|turn| Some(*turn) == running);
        let now = self.app.clock.now_ms();
        let spoke = std::mem::take(&mut cursor.spoke)
            && !open_cards::open_in(&view.books.artifacts, now).is_empty();
        if cursor.unsettled.len() == told && !form_made && !spoke {
            return;
        }
        let agent_id = &member.record.agent_id;
        let sender = self.catchers.entry(agent_id.clone()).or_insert_with(|| {
            let (send, receive) = mpsc::unbounded_channel();
            tokio::spawn(decision_catcher::run_chat(
                self.app.clone(),
                agent_id.clone(),
                self.started_ms,
                receive,
            ));
            send
        });
        let _ = sender.send(());
    }

    fn process_entries(
        &mut self,
        member: &Member,
        entries: &[Versioned],
        cursor: &mut ObserverCursor,
    ) {
        for version in entries {
            if version.live {
                continue;
            }
            match &version.entry {
                Entry::Reply(reply) => {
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
                    cursor.unsettled.insert(reply.turn);
                    self.queue(agent, row);
                }
                Entry::Note(note) => {
                    let agent = &member.record.agent_id;
                    if version.ts_ms >= self.started_ms
                        && self.seen.insert(format!("{agent}:note:{}", note.id))
                    {
                        cursor.unsettled.insert(note.turn);
                        self.queue(agent, Row::note(note, &cursor.conversation, version.ts_ms));
                    }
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
                    if !self.seen.insert(seen_key) || version.ts_ms < self.started_ms {
                        continue;
                    }
                    cursor.spoke |= self.seen.insert(spoke_key(member, &message.id));
                    self.queue(
                        &member.record.agent_id,
                        Row {
                            text: message.text.clone(),
                            id: message_id,
                            at_ms: version.ts_ms,
                            user: true,
                            is_note: false,
                            conversation: member.record.conversation_id.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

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
