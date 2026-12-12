//! Counts survive a Host restart. Popup order remains confined to one
//! process epoch. A snapshot is evidence of a count, never a popup request.

use super::{Engine, Object, Value, json};
use std::collections::HashMap;

pub(super) const FEATURE: &str = "chat_read_cursor";
pub(super) const READ_TAG: &str = "visible-chat-read:";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Cursor {
    latest: u64,
    read_through: u64,
    /// Opening a cached pane or just receiving an SSE event does not
    /// establish that its new row has reached the transcript.
    message: String,
    revision: i64,
    conversation: String,
    submitted: Option<u64>,
    failures: u32,
}

impl Cursor {
    fn parse(row: &Object) -> Option<(u64, u64)> {
        let cursor = row.get("chat_cursor")?.as_object()?;
        let latest = cursor.get("latest")?.as_u64()?;
        let read = cursor.get("read_through")?.as_u64()?;
        (read <= latest).then_some((latest, read))
    }

    fn merge(&mut self, row: &Object, latest: u64, read: u64) -> bool {
        let mut advanced = latest > self.latest || read > self.read_through;
        if latest > self.latest {
            self.message.clear();
            self.revision = 0;
            self.conversation.clear();
            self.latest = latest;
            self.submitted = None;
            self.failures = 0;
        }
        if latest == self.latest {
            if let Some(id) = row
                .get("source_message_id")
                .or_else(|| row.get("chat_cursor_message_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                // A roster and an SSE frame can carry the same counters,
                // but only the second frame may identify the source.
                if self.message.is_empty() {
                    self.message = id.to_owned();
                    advanced = true;
                }
            }
            if let Some(revision) = row
                .get("head_revision")
                .and_then(Value::as_i64)
                .filter(|r| *r > 0)
            {
                let conversation = json::string(row, "conversation_id");
                if !conversation.is_empty()
                    && (self.conversation.is_empty() || self.conversation == conversation)
                {
                    advanced |= self.revision == 0 && self.message.is_empty();
                    self.revision = self.revision.max(revision);
                    self.conversation = conversation;
                }
            }
        }
        self.read_through = self.read_through.max(read);
        advanced
    }

    fn unread(&self) -> bool {
        self.latest > self.read_through
    }

    fn loaded(&self, conversation: &clarp_core::conversation::Conversation) -> bool {
        if !self.unread()
            || self.submitted.is_some()
            || conversation.loading()
            || conversation.is_empty()
        {
            return false;
        }
        // The fleet can publish a cursor just before the actor publishes
        // its new transcript head. A known source wins over that older head.
        if !self.message.is_empty() {
            return conversation.index_of(&self.message).is_some();
        }
        self.revision > 0
            && self.revision <= conversation.latest_revision()
            && !self.conversation.is_empty()
            && self.conversation == conversation.conversation_id()
    }
}

#[derive(Default)]
pub(super) struct Book {
    pub(super) enabled: bool,
    // A session name may be reused. The immutable agent id owns its counts.
    by_agent: HashMap<String, Cursor>,
    pub(super) restored_selection: Option<String>,
    next_submission: u64,
}

impl Book {
    pub(super) fn restore(&mut self, saved: &Object) {
        self.by_agent.clear();
        let Some(cursors) = saved.get("chat_cursors").and_then(Value::as_object) else {
            return;
        };
        for (id, row) in cursors {
            if !id.is_empty()
                && let Some((latest, read_through)) = row.as_object().and_then(Cursor::parse)
            {
                self.by_agent.insert(
                    id.clone(),
                    Cursor {
                        latest,
                        read_through,
                        ..Cursor::default()
                    },
                );
            }
        }
    }

    pub(super) fn save(&self) -> Value {
        Value::Object(self.by_agent.iter().map(|(id, cursor)| {
            (id.clone(), json!({"chat_cursor": {"latest": cursor.latest, "read_through": cursor.read_through}}))
        }).collect())
    }

    pub(super) fn clear(&mut self) {
        self.by_agent.clear();
    }

    pub(super) fn configure(&mut self, enabled: bool) {
        self.enabled = enabled;
        for cursor in self.by_agent.values_mut() {
            cursor.submitted = None;
            cursor.failures = 0;
        }
    }
}

impl Engine {
    pub(super) fn configure_chat_cursors(&mut self, enabled: bool) {
        // The same instance can return to event-based reads. Drop badges
        // whose only authority was a cursor. Keep legacy contributors and
        // independent popup boundaries for that Host.
        let sessions: Vec<_> = self
            .roster
            .agents()
            .iter()
            .filter(|agent| {
                self.notifications
                    .cursors
                    .by_agent
                    .contains_key(&agent.agent_id)
            })
            .map(|agent| agent.session.clone())
            .collect();
        self.notifications.cursors.configure(enabled);
        if enabled {
            for session in sessions {
                self.restore_cursor_badge(&session);
            }
        } else if !self.notifications.cursors.by_agent.is_empty() {
            self.notifications.cursors.clear();
            for session in sessions {
                if !self.notifications.unread.contains_key(&session) {
                    self.mutate_roster(|roster| roster.clear_unread(&session));
                }
            }
            self.save_notification_reads();
        }
    }

    pub(crate) fn has_chat_cursors(&self) -> bool {
        self.server_info_loaded && !self.server_id.is_empty() && self.notifications.cursors.enabled
    }

    pub(crate) fn chat_cursor_unread(&self, session: &str) -> Option<bool> {
        if !self.has_chat_cursors() {
            return None;
        }
        let agent = self.roster.find(session)?;
        self.notifications
            .cursors
            .by_agent
            .get(&agent.agent_id)
            .map(|c| c.unread() && !agent.quiet && !agent.muted && agent.role != "helper")
    }

    pub(crate) fn restore_cursor_badge(&mut self, session: &str) {
        if let Some(unread) = self.chat_cursor_unread(session) {
            // Once a row has a durable count, local events from older
            // Hosts cannot keep its badge alive. Popup boundaries remain
            // independent and are never advanced from a roster snapshot.
            self.notifications.unread.remove(session);
            if self
                .roster
                .find(session)
                .is_some_and(|r| r.unread == unread)
            {
                return;
            }
            self.mutate_roster(|roster| {
                if unread {
                    roster.mark_unread(session);
                } else {
                    roster.clear_unread(session);
                }
            });
        }
    }

    pub(super) fn valid_chat_cursor(&self, row: &Object) -> bool {
        let session = json::string(row, "session");
        let agent = json::string(row, "agent_id");
        !session.is_empty()
            && !agent.is_empty()
            && self.notification_host_matches(row)
            && self
                .roster
                .find(&session)
                .is_none_or(|r| r.agent_id == agent && !r.quiet)
            && Cursor::parse(row).is_some()
    }

    /// When this selection is restored from a workspace or roster, wait for
    /// server-info. On modern Hosts only a visible tail may advance a read.
    pub(crate) fn restored_chat(&mut self, session: &str) {
        if !self.server_info_loaded {
            self.notifications.cursors.restored_selection = Some(session.to_owned());
        } else if !self.has_chat_cursors() {
            self.api.post_json(
                &format!("select:{session}"),
                "/select",
                json!({"session": session}),
                None,
            );
        }
    }

    /// Returns whether the event is already covered, or None for a legacy
    /// event. Ignore foreign or malformed cursor-bearing inputs completely.
    pub(crate) fn merge_chat_cursor(&mut self, row: &Object) -> Option<bool> {
        if !self.has_chat_cursors() || !row.contains_key("chat_cursor") {
            return None;
        }
        let session = json::string(row, "session");
        let agent = json::string(row, "agent_id");
        if !self.valid_chat_cursor(row) {
            return Some(true);
        }
        let Some((latest, read)) = Cursor::parse(row) else {
            return Some(true);
        };
        let cursor = self
            .notifications
            .cursors
            .by_agent
            .entry(agent)
            .or_default();
        let changed = cursor.merge(row, latest, read);
        let covered = latest <= cursor.read_through;
        self.restore_cursor_badge(&session);
        if changed {
            self.save_notification_reads();
            if self.selected == session && !covered {
                self.changes.push(crate::Change::Roster);
            }
        }
        Some(covered)
    }

    pub(crate) fn snapshot_chat_cursors(&mut self, snapshot: &Object) {
        if !self.has_chat_cursors() || !self.notification_host_matches(snapshot) {
            return;
        }
        let mut changed = false;
        for row in json::array(snapshot, "agents")
            .iter()
            .filter_map(Value::as_object)
        {
            let session = json::string(row, "session");
            let agent = json::string(row, "agent_id");
            if agent.is_empty()
                || !self.notification_host_matches(row)
                || !self
                    .roster
                    .find(&session)
                    .is_some_and(|r| r.agent_id == agent && !r.quiet)
            {
                continue;
            }
            let Some((latest, read)) = Cursor::parse(row) else {
                // An event for a new agent can precede its first row. An
                // earlier snapshot still needs to project the known mark.
                self.restore_cursor_badge(&session);
                continue;
            };
            let updated = self
                .notifications
                .cursors
                .by_agent
                .entry(agent)
                .or_default()
                .merge(row, latest, read);
            changed |= updated;
            self.restore_cursor_badge(&session);
            if updated && self.selected == session && latest > read {
                self.changes.push(crate::Change::Roster);
            }
        }
        if changed {
            self.save_notification_reads();
        }
    }

    /// The UI calls this only when a focused, visible pane actually follows
    /// the end. Send only the latest loaded position, one attempt at a time.
    pub fn read_visible_chat(&mut self, session: &str) {
        if session.is_empty() || self.selected != session {
            return;
        }
        on_peer!(self.peer_mut(session), |engine, local| engine
            .read_visible_chat(local));
        if !self.has_chat_cursors() || !self.connected() || self.catching_up.contains(session) {
            return;
        }
        let Some(agent) = self.roster.find(session).filter(|r| !r.quiet) else {
            return;
        };
        let book = &mut self.notifications.cursors;
        let Some(cursor) = book.by_agent.get_mut(&agent.agent_id) else {
            return;
        };
        if !self
            .conversations
            .get(session)
            .is_some_and(|c| cursor.loaded(c))
        {
            return;
        }
        let latest = cursor.latest;
        book.next_submission = book.next_submission.wrapping_add(1);
        cursor.submitted = Some(book.next_submission);
        let tag = format!(
            "{READ_TAG}{}",
            json!([
                self.server_id,
                session,
                agent.agent_id,
                latest,
                book.next_submission
            ])
        );
        self.api.post_json(
            &tag,
            "/chat-read",
            json!({
                "session": session, "agent_id": agent.agent_id, "if_latest": latest
            }),
            None,
        );
    }

    fn pending_read(&mut self, scope: &str) -> Option<&mut Cursor> {
        let (host, session, agent, latest, submission) =
            serde_json::from_str::<(String, String, String, u64, u64)>(scope).ok()?;
        if host != self.server_id
            || !self.has_chat_cursors()
            || !self
                .roster
                .find(&session)
                .is_some_and(|r| r.agent_id == agent && !r.quiet)
        {
            return None;
        }
        self.notifications
            .cursors
            .by_agent
            .get_mut(&agent)
            .filter(|cursor| {
                cursor.unread() && cursor.latest == latest && cursor.submitted == Some(submission)
            })
    }

    pub(super) fn visible_read_failed(&mut self, scope: &str, status: u16) {
        let Some(cursor) = self.pending_read(scope) else {
            return;
        };
        if matches!(status, 0 | 408 | 429 | 500..=599) {
            let delay = std::time::Duration::from_secs((1u64 << cursor.failures.min(6)).min(60));
            cursor.failures = cursor.failures.saturating_add(1);
            self.after(delay, crate::Message::ChatReadRetryDue(scope.into()));
        }
        // A lost response might already have committed. A conflict may
        // reveal a later unread. Never turn either into a blanket read.
        self.request_snapshot();
    }

    pub(crate) fn chat_read_retry_due(&mut self, scope: &str) {
        if let Some(cursor) = self.pending_read(scope) {
            cursor.submitted = None;
            // Ask the UI to re-evaluate visibility and scroll position.
            // A timer alone cannot acknowledge a chat.
            self.changes.push(crate::Change::Roster);
        }
    }

    pub(super) fn visible_read_response(&mut self, scope: &str, row: &Object) {
        if !self.has_chat_cursors() {
            return;
        }
        if let Ok((host, session, agent, latest, _)) =
            serde_json::from_str::<(String, String, String, u64, u64)>(scope)
            && host == self.server_id
            && row.get("ok").and_then(Value::as_bool) == Some(true)
            && row.get("session").and_then(Value::as_str) == Some(session.as_str())
            && row.get("agent_id").and_then(Value::as_str) == Some(agent.as_str())
            && !row.contains_key("decision_id")
            && Cursor::parse(row) == Some((latest, latest))
        {
            self.chat_read_event(&session, row);
        }
    }
}
