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
    /// Last unread notice processed from the event stream. A roster
    /// cannot advance this value, even if it arrives before the event.
    notified_through: u64,
    /// Opening a cached pane or just receiving an SSE event does not
    /// establish that its new row has reached the transcript.
    message: String,
    /// A streamed draft may have the same id as the completed reply.
    message_revision: i64,
    revision: i64,
    conversation: String,
    submitted: Option<u64>,
    failures: u32,
}

impl Cursor {
    fn parse(row: &Object) -> Option<(u64, u64)> {
        let positions = clarp_core::protocol::chat_cursor_positions(row)?;
        if let Some(revision) = row.get("chat_cursor_message_revision")
            && (revision.as_i64().is_none_or(|r| r <= 0) || Self::source(row).is_none())
        {
            return None;
        }
        Some(positions)
    }

    fn source(row: &Object) -> Option<&str> {
        row.get("chat_cursor_message_id")
            .or_else(|| row.get("source_message_id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    }

    fn merge(&mut self, row: &Object, latest: u64, read: u64) -> bool {
        let mut advanced = latest > self.latest || read > self.read_through;
        if latest > self.latest {
            self.message.clear();
            self.message_revision = 0;
            self.revision = 0;
            self.conversation.clear();
            self.latest = latest;
            self.submitted = None;
            self.failures = 0;
        }
        if latest == self.latest {
            if let Some(id) = Self::source(row) {
                // A roster and an SSE frame can carry the same counters,
                // but only the second frame may identify the source.
                if self.message.is_empty() {
                    self.message = id.to_owned();
                    advanced = true;
                }
                if self.message == id
                    && let Some(required) = row
                        .get("chat_cursor_message_revision")
                        .and_then(Value::as_i64)
                    && required > self.message_revision
                {
                    self.message_revision = required;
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

    fn loaded(
        &self,
        expected: &str,
        conversation: &clarp_core::conversation::Conversation,
    ) -> bool {
        if !self.unread()
            || self.submitted.is_some()
            || (!expected.is_empty() && expected != conversation.conversation_id())
            || conversation.loading()
            || conversation.is_empty()
        {
            return false;
        }
        // The fleet can publish a cursor just before the actor publishes
        // its new transcript head. A known source wins over that older head.
        if !self.message.is_empty() {
            return conversation
                .index_of(&self.message)
                .and_then(|index| conversation.rows().get(index))
                .is_some_and(|m| {
                    m.role == "assistant"
                        && !m.pending
                        && !m.activity
                        && m.kind != "live"
                        && m.phase != "commentary"
                        && m.revision >= self.message_revision
                });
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
    // A read may arrive while the roster still names the previous agent.
    // Bind it to both fields until a snapshot confirms the pair.
    waiting_reads: HashMap<(String, String), u64>,
    // Session and whether the user picked it while server-info was in flight.
    pub(super) pending_selection: Option<(String, bool)>,
    next_submission: u64,
}

impl Book {
    pub(super) fn restore(&mut self, saved: &Object) {
        self.clear();
        for entry in json::array(saved, "waiting_chat_reads") {
            if let Ok((session, agent, position)) =
                serde_json::from_value::<(String, String, u64)>(entry)
                && !session.is_empty()
                && !agent.is_empty()
            {
                self.waiting_reads.insert((session, agent), position);
            }
        }
        let Some(cursors) = saved.get("chat_cursors").and_then(Value::as_object) else {
            return;
        };
        for (id, row) in cursors {
            if !id.is_empty()
                && let Some(row) = row.as_object()
                && let Some((latest, read_through)) = Cursor::parse(row)
            {
                let mut cursor = Cursor::default();
                cursor.merge(row, latest, read_through);
                cursor.notified_through = row
                    .get("notified_through")
                    .and_then(Value::as_u64)
                    .filter(|n| *n <= latest)
                    .unwrap_or_default();
                self.by_agent.insert(id.clone(), cursor);
            }
        }
    }

    pub(super) fn save(&self) -> Value {
        Value::Object(self.by_agent.iter().map(|(id, cursor)| {
            let mut row = json!({"chat_cursor": {"latest": cursor.latest, "read_through": cursor.read_through}});
            row["notified_through"] = json!(cursor.notified_through);
            if cursor.unread() && !cursor.message.is_empty() {
                row["chat_cursor_message_id"] = json!(cursor.message);
                if cursor.message_revision > 0 {
                    row["chat_cursor_message_revision"] = json!(cursor.message_revision);
                }
            }
            (id.clone(), row)
        }).collect())
    }

    pub(super) fn clear(&mut self) {
        self.by_agent.clear();
        self.waiting_reads.clear();
    }

    pub(super) fn save_waiting(&self) -> Value {
        Value::Array(
            self.waiting_reads
                .iter()
                .map(|((session, agent), read)| json!([session, agent, read]))
                .collect(),
        )
    }

    fn confirm_read(&mut self, session: &str, agent: &str) -> bool {
        let Some(position) = self
            .waiting_reads
            .remove(&(session.to_owned(), agent.to_owned()))
        else {
            return false;
        };
        self.by_agent.entry(agent.to_owned()).or_default().merge(
            &Object::new(),
            position,
            position,
        );
        true
    }

    pub(super) fn configure(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.release_submissions();
        }
    }

    fn release_submissions(&mut self) {
        for cursor in self.by_agent.values_mut() {
            cursor.submitted = None;
            cursor.failures = 0;
        }
    }
}

impl Engine {
    /// Replacing the HTTP endpoint retires its in-flight responses. An
    /// event-stream resubscription alone does not cancel HTTP requests.
    pub(crate) fn reset_visible_read_attempts(&mut self) {
        self.notifications.cursors.release_submissions();
    }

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
        } else if !self.notifications.cursors.by_agent.is_empty()
            || !self.notifications.cursors.waiting_reads.is_empty()
        {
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

    /// A reply can arrive before a reconnect confirms an upgraded Host.
    /// Persist its order, while the handshake still gates reads and focus.
    pub(crate) fn accepts_cursor_events(&self) -> bool {
        self.has_chat_cursors()
            || (self.notification_features_stale() && self.server_info_loaded && !self.server_id.is_empty())
    }

    pub(crate) fn chat_cursor_unread(&self, session: &str) -> Option<bool> {
        self.chat_cursor_unread_count(session).map(|count| count > 0)
    }

    fn chat_cursor_unread_count(&self, session: &str) -> Option<i32> {
        if !self.has_chat_cursors() {
            return None;
        }
        let agent = self
            .roster
            .find(session)
            .or_else(|| self.verified_route(session))?;
        self.notifications
            .cursors
            .by_agent
            .get(&agent.agent_id)
            .map(|cursor| {
                if agent.quiet || agent.muted || agent.role == "helper" {
                    return 0;
                }
                i32::try_from(cursor.latest.saturating_sub(cursor.read_through)).unwrap_or(i32::MAX)
            })
    }

    pub fn selected_chat_unread(&self) -> bool {
        let session = self.selected_session();
        on_peer!(self.peer_ref(session), |engine, local| engine
            .chat_cursor_unread(local)
            .unwrap_or(false));
        self.chat_cursor_unread(session).unwrap_or(false)
    }

    pub(super) fn accept_verified_cursor(&mut self, row: &Object) {
        if self.has_chat_cursors() {
            let session = json::string(row, "session");
            let agent = json::string(row, "agent_id");
            let moved = self.notifications.cursors.confirm_read(&session, &agent);
            self.merge_chat_cursor(row);
            if moved {
                self.save_notification_reads();
            }
        }
    }

    /// Two distinct replies can have the same preview. A device-local
    /// "until next message" filter can compare their positions instead.
    pub fn latest_chat_position(&self, session: &str) -> Option<u64> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .latest_chat_position(local));
        if !self.has_chat_cursors() {
            return None;
        }
        let agent = self.roster.find(session)?;
        self.notifications
            .cursors
            .by_agent
            .get(&agent.agent_id)
            .map(|cursor| cursor.latest)
    }

    pub(crate) fn restore_cursor_badge(&mut self, session: &str) {
        if let Some(count) = self.chat_cursor_unread_count(session) {
            // Once a row has a durable count, local events from older
            // Hosts cannot keep its badge alive. Popup boundaries remain
            // independent and are never advanced from a roster snapshot.
            self.notifications.unread.remove(session);
            self.mutate_roster(|roster| roster.set_counted_unread(session, count));
        }
    }

    /// Roster deltas carry row data inside `fields` and identity in the
    /// envelope. Merge the cursor through the same path as a whole row.
    pub(crate) fn merge_roster_cursor(&mut self, event: &Object, owner: &Object, fields: &Object) {
        if !fields.contains_key("chat_cursor")
            || !self.notification_host_matches(event)
            || !self.notification_host_matches(owner)
        {
            return;
        }
        let mut row = fields.clone();
        for key in ["session", "agent_id"] {
            row.remove(key);
            if let Some(value) = owner.get(key) {
                row.insert(key.to_owned(), value.clone());
            }
        }
        self.merge_chat_cursor(&row);
    }

    fn valid_chat_cursor(&self, row: &Object) -> bool {
        let session = json::string(row, "session");
        let agent = json::string(row, "agent_id");
        !session.is_empty()
            && !agent.is_empty()
            && self.notification_host_matches(row)
            && match self.roster.find(&session) {
                Some(r) => r.agent_id == agent && !r.quiet,
                None => self.roster.find_by_agent_id(&agent).is_none(),
            }
            && Cursor::parse(row).is_some()
    }

    /// An authenticated, complete read can retire this owner's popup
    /// immediately. Only the roster can authorize changing the visible row.
    pub(super) fn accept_cursor_read(&mut self, session: &str, row: &Object) -> bool {
        let agent = json::string(row, "agent_id");
        let Some((latest, read)) = Cursor::parse(row) else {
            return false;
        };
        if agent.is_empty()
            || read != latest
            || row.contains_key("decision_id")
            || row.get("session").and_then(Value::as_str) != Some(session)
            || !self.notification_host_matches(row)
        {
            return false;
        }
        if let Some(owner) = self
            .roster
            .find(session)
            .or_else(|| self.verified_route(session))
            .filter(|r| r.agent_id == agent)
        {
            if owner.quiet {
                return false;
            }
            self.merge_chat_cursor(row);
        } else {
            if self.roster.find_by_agent_id(&agent).is_some() {
                return false;
            }
            let waiting = &mut self.notifications.cursors.waiting_reads;
            let key = (session.to_owned(), agent);
            if waiting.get(&key).is_none_or(|prior| read > *prior) {
                waiting.insert(key, read);
                self.save_notification_reads();
                self.request_snapshot();
            }
        }
        true
    }

    /// Clear both stages of an unsent selection, before capability negotiation
    /// and behind a previous focus acknowledgement on this connection.
    pub(crate) fn cancel_pending_focus(&mut self) {
        self.notifications.cursors.pending_selection = None;
        let _ = self.api.cancel_queued_focus();
    }

    /// Wait for server-info even when notification settings are hidden.
    /// An explicit click still needs to set focus after negotiation.
    pub(crate) fn focus_chat(&mut self, session: &str, explicit: bool) {
        if !self.server_info_loaded || self.notification_features_stale() {
            let pending = &mut self.notifications.cursors.pending_selection;
            let chosen = explicit
                || pending
                    .as_ref()
                    .is_some_and(|(name, picked)| name == session && *picked);
            *pending = Some((session.to_owned(), chosen));
            return;
        }
        if self.notifications.cursors.enabled {
            if explicit {
                self.api.focus_without_read(session);
            }
        } else if explicit {
            self.api.select_chat(session);
        } else {
            self.api.restore_chat_focus(session);
        }
    }

    /// Returns whether the event is already covered, or None for a legacy
    /// event. Ignore foreign or malformed cursor-bearing inputs completely.
    pub(crate) fn merge_chat_cursor(&mut self, row: &Object) -> Option<bool> {
        if !self.accepts_cursor_events() || !row.contains_key("chat_cursor") {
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
        if !self.notifications.cursors.waiting_reads.is_empty()
            && self
                .notifications
                .cursors
                .waiting_reads
                .get(&(session.clone(), agent.clone()))
                .is_some_and(|seen| latest <= *seen)
        {
            return Some(true);
        }
        let cursor = self
            .notifications
            .cursors
            .by_agent
            .entry(agent)
            .or_default();
        let changed = cursor.merge(row, latest, read);
        let notice = row.get("type").and_then(Value::as_str) == Some("user-notification");
        let replay = notice && latest <= cursor.notified_through;
        let covered = latest <= cursor.read_through;
        if notice && !replay {
            cursor.notified_through = latest;
        }
        self.restore_cursor_badge(&session);
        if changed || (notice && !replay) {
            self.save_notification_reads();
            if self.selected == session && !covered {
                self.changes.push(crate::Change::Roster);
            }
        }
        Some(covered || replay)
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
            let book = &mut self.notifications.cursors;
            if !book.waiting_reads.is_empty() {
                changed |= book.confirm_read(&session, &agent);
            }
            let Some((latest, read)) = Cursor::parse(row) else {
                // An event for a new agent can precede its first row. An
                // earlier snapshot still needs to project the known mark.
                self.restore_cursor_badge(&session);
                continue;
            };
            let updated = book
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
        if !self.has_chat_cursors()
            || self.notification_features_stale()
            || !self.connected()
            || self.catching_up.contains_key(session)
        {
            return;
        }
        let Some((_, owner, conversation)) = self.transcript_identity(session) else {
            return;
        };
        if self.chat_cursor_unread(session) != Some(true) {
            return;
        }
        let Some(cursor) = self.notifications.cursors.by_agent.get(owner) else {
            return;
        };
        if !self
            .conversations
            .get(session)
            .is_some_and(|log| cursor.loaded(conversation, log))
        {
            return;
        };
        let agent = owner.to_owned();
        let book = &mut self.notifications.cursors;
        let Some(cursor) = book.by_agent.get_mut(&agent) else {
            return;
        };
        let latest = cursor.latest;
        book.next_submission = book.next_submission.wrapping_add(1);
        cursor.submitted = Some(book.next_submission);
        let tag = format!(
            "{READ_TAG}{}",
            json!([self.server_id, session, agent, latest, book.next_submission])
        );
        self.api.post_json(
            &tag,
            "/chat-read",
            json!({
                "session": session, "agent_id": agent, "if_latest": latest
            }),
            None,
        );
    }

    fn pending_read(&mut self, scope: &str) -> Option<&mut Cursor> {
        let (host, _session, agent, latest, submission) =
            serde_json::from_str::<(String, String, String, u64, u64)>(scope).ok()?;
        // An archived row can leave the roster during backoff. Release
        // this specific attempt even while hidden. Only read_visible_chat
        // may send a new one, after checking the current roster and tail.
        if host != self.server_id || !self.has_chat_cursors() {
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
            && self.notification_host_matches(row)
            && Cursor::parse(row) == Some((latest, latest))
        {
            self.chat_read_event(&session, row);
        } else {
            // The outcome of this attempt is unknown. Reconcile the Host
            // and release this attempt after backoff just as for a lost ACK.
            self.visible_read_failed(scope, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::conversation::{Conversation, LoadKind};

    #[test]
    fn only_the_named_row_at_the_required_revision_can_cover_a_reply() {
        let row = json!({"chat_cursor":{"latest":1,"read_through":0},
            "source_message_id":"answer","chat_cursor_message_revision":41});
        let mut mark = Cursor::default();
        mark.merge(row.as_object().unwrap(), 1, 0);
        let mut book = Book::default();
        book.by_agent.insert("agent".into(), mark);
        let mut restored = Book::default();
        let mut saved = Object::new();
        saved.insert("chat_cursors".into(), book.save());
        restored.restore(&saved);
        let cursor = restored.by_agent.get_mut("agent").unwrap();
        cursor.merge(&Object::new(), 1, 0);
        let mut log = Conversation::new();
        for (revision, kind, ready) in [(40, "", false), (41, "live", false), (41, "", true)] {
            let page = json!({"latest_revision":42,"conversation_id":"c","turns":[
                {"role":"assistant","id":"answer","kind":kind,"revision":revision,"text":"One"},
                {"role":"user","id":"later","revision":42,"text":"Two"}
            ]});
            log.apply_log(page.as_object().unwrap(), LoadKind::Replace);
            assert!(!cursor.loaded("new-transcript", &log));
            assert_eq!(
                cursor.loaded("c", &log),
                ready,
                "revision {revision}, kind {kind}"
            );
        }
        // An unrelated note at the next position inherits no requirement.
        let note = json!({"source_message_id":"note"});
        cursor.merge(note.as_object().unwrap(), 2, 0);
        assert_eq!(cursor.message_revision, 0);
        assert!(!cursor.loaded("c", &log));
        let malformed = json!({"chat_cursor":{"latest":3,"read_through":0},
            "source_message_id":"answer","chat_cursor_message_revision":true});
        assert_eq!(Cursor::parse(malformed.as_object().unwrap()), None);
    }

    #[test]
    fn only_the_named_session_consumes_an_early_read_after_restart() {
        let mut book = Book::default();
        book.waiting_reads.insert(("oak".into(), "next".into()), 7);
        let mut saved = Object::new();
        saved.insert("waiting_chat_reads".into(), book.save_waiting());
        let mut recovered = Book::default();
        recovered.restore(&saved);
        assert!(!recovered.confirm_read("oak", "other"));
        assert!(!recovered.confirm_read("ash", "next"));
        assert!(recovered.by_agent.is_empty());
        assert!(recovered.confirm_read("oak", "next"));
        assert!(!recovered.confirm_read("oak", "next"));
        let cursor = recovered.by_agent.get_mut("next").unwrap();
        cursor.merge(&Object::new(), 7, 1);
        assert!(!cursor.unread());
        cursor.merge(&Object::new(), 8, 7);
        assert!(cursor.unread());
        assert_eq!(cursor.latest - cursor.read_through, 1);
        assert!(recovered.waiting_reads.is_empty());
    }

    #[test]
    fn refreshing_the_same_cursor_contract_preserves_submissions_and_backoff() {
        let mut book = Book::default();
        book.configure(true);
        book.by_agent.insert(
            "owner".into(),
            Cursor {
                latest: 11,
                read_through: 9,
                submitted: Some(42),
                failures: 2,
                ..Default::default()
            },
        );
        book.configure(true);
        let retained = &book.by_agent["owner"];
        assert_eq!(retained.submitted, Some(42));
        assert_eq!(retained.failures, 2);
        book.release_submissions();
        let released = &book.by_agent["owner"];
        assert_eq!(released.submitted, None);
        assert_eq!(released.failures, 0);
        assert_eq!((released.latest, released.read_through), (11, 9));
    }

    #[test]
    fn archived_read_retry_releases_only_the_original_attempt() {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.server_id = "host".into();
        engine.server_info_loaded = true;
        engine.notifications.cursors.configure(true);
        engine.notifications.cursors.by_agent.insert(
            "original".into(),
            Cursor {
                latest: 9,
                read_through: 8,
                submitted: Some(4),
                ..Default::default()
            },
        );
        // There is no active roster row while the original agent is archived.
        for stale in [
            json!(["host", "oak", "replacement", 9, 4]),
            json!(["host", "oak", "original", 9, 3]),
            json!(["host", "oak", "original", 8, 4]),
            json!(["peer", "oak", "original", 9, 4]),
        ] {
            engine.chat_read_retry_due(&stale.to_string());
            assert_eq!(
                engine.notifications.cursors.by_agent["original"].submitted,
                Some(4)
            );
        }
        engine.chat_read_retry_due(&json!(["host", "oak", "original", 9, 4]).to_string());
        let mark = &engine.notifications.cursors.by_agent["original"];
        assert_eq!(mark.submitted, None);
        assert!(mark.unread());
        assert!(engine.changes.contains(&crate::Change::Roster));
    }
}
