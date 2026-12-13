//! An event may reach a reconnected stream before the answer about
//! capabilities or before a replacement agent reaches the cached roster.

use super::{Engine, Incoming, Object, decisions::REPLAY_LIMIT, json};

pub(super) struct Pending {
    pub(super) scope: u64,
    event: Object,
    /// A snapshot that started before the conflicting event may still
    /// describe the old owner. Require one requested after that event.
    after_snapshot: Option<u64>,
}

impl Pending {
    fn is_read(&self) -> bool {
        matches!(
            self.event.get("type").and_then(|kind| kind.as_str()),
            Some("agent-focus" | clarp_core::notify_events::CHAT_READ)
        )
    }

    pub(super) fn question_on(&self, artifact: &str) -> bool {
        self.event.get("artifact_id").and_then(|id| id.as_str()) == Some(artifact)
            && self
                .event
                .get("decision_id")
                .and_then(|id| id.as_str())
                .is_some_and(|id| !id.is_empty())
    }

    pub(super) fn closed(&self, artifact: &str, decision: &str) -> Option<(String, String)> {
        if !self.question_on(artifact) {
            return None;
        }
        let id = json::string(&self.event, "decision_id");
        (decision.is_empty() || id == decision).then(|| (json::string(&self.event, "session"), id))
    }
}

impl Engine {
    fn conflicting_owner(&self, session: &str, owner: &str) -> bool {
        !owner.is_empty()
            && !session.is_empty()
            && !session.starts_with("pair:")
            && self.roster.find(session).or_else(|| self.archived.find(session)).is_some_and(|row| {
                (self.accepts_cursor_events() || !row.agent_id.is_empty()) && row.agent_id != owner
            })
    }

    /// Legacy read boundaries apply to a session. Wait for the new owner
    /// before applying them, but let durable, owner-scoped receipts through.
    pub(crate) fn defer_replaced_read(&mut self, session: &str, event: &Object) -> bool {
        if (self.accepts_cursor_events() && event.contains_key("chat_cursor"))
            || !self.notification_events_offered()
            || !self.notification_host_matches(event)
            || !self.conflicting_owner(session, &json::string(event, "agent_id"))
        {
            return false;
        }
        self.queue_notice(event, Some(self.snapshot_generation));
        self.request_snapshot();
        true
    }

    pub(super) fn defer_notification(&mut self, event: &Object, notice: &Incoming) -> bool {
        let owner = json::string(event, "agent_id");
        let conflicting = self.conflicting_owner(&notice.session, &owner);
        // On a downgrade there may never be another copy of this
        // unnumbered event. A stale cursor must not veto the legacy mark.
        let unnumbered = self.notification_features_stale()
            && self.has_chat_cursors()
            && !event.contains_key("chat_cursor")
            && notice.decision_id.is_empty()
            && notice.unread != Some(false)
            && !matches!(
                notice.event.as_str(),
                "job_done" | "helper_report" | "account" | "call"
            );
        // A question carries an owner but no chat cursor on both sides
        // of an upgrade. Its popup boundary depends on the live contract.
        let ambiguous = self.notification_features_stale() && !notice.decision_id.is_empty();
        // A confirmed predecessor can still be waiting on server-info.
        // Preserve arrival order for a competing reply as well as a card.
        let scope = self.api.scope();
        let previous = (!owner.is_empty() && !conflicting)
            .then(|| {
                self.notifications.pending.iter().rev().find(|p| {
                    p.scope == scope
                        && p.event.get("session").and_then(|s| s.as_str()) == Some(notice.session.as_str())
                        && p.event.get("agent_id").and_then(|id| id.as_str())
                            == Some(owner.as_str())
                })
            })
            .flatten();
        if !conflicting && !unnumbered && !ambiguous && previous.is_none() {
            return false;
        }
        let after_snapshot = if conflicting {
            Some(self.snapshot_generation)
        } else {
            previous.and_then(|p| p.after_snapshot)
        };
        self.queue_notice(event, after_snapshot);
        if conflicting {
            // The regular coalesced roster request includes a second
            // pass if a previous snapshot was already in flight.
            self.request_snapshot();
        }
        true
    }

    fn queue_notice(&mut self, event: &Object, after_snapshot: Option<u64>) {
        let pending = &mut self.notifications.pending;
        if pending.len() >= REPLAY_LIMIT {
            pending.pop_front();
        }
        pending.push_back(Pending {
            scope: self.api.scope(),
            event: event.clone(),
            after_snapshot,
        });
    }

    pub(crate) fn resume_notifications(&mut self, snapshot: Option<u64>) {
        let scope = self.api.scope();
        let mut queued = std::mem::take(&mut self.notifications.pending);
        queued.retain(|pending| pending.scope == scope);
        // A second device can read a replacement's alert before this
        // desktop learns the owner. Install its receipt before any popup.
        queued.make_contiguous().sort_by_key(|p| !p.is_read());
        for mut pending in queued {
            if let Some(sent_before) = pending.after_snapshot {
                if !snapshot.is_some_and(|id| id > sent_before) {
                    self.notifications.pending.push_back(pending);
                    continue;
                }
                let session = json::string(&pending.event, "session");
                let agent = json::string(&pending.event, "agent_id");
                if !self
                    .roster
                    .find(&session)
                    .is_some_and(|row| row.agent_id == agent)
                {
                    // The authoritative roster still disagrees. Do not
                    // keep probing for a previous occupant of this chat.
                    continue;
                }
                pending.after_snapshot = None;
            }
            if self.notification_features_stale() {
                self.notifications.pending.push_back(pending);
            } else if self.notification_host_matches(&pending.event)
                || (!self.accepts_cursor_events()
                    && !pending.event.contains_key("server_instance_id")
                    && !pending.event.contains_key("server_id"))
            {
                // Permission may have narrowed since the original alert.
                // Keep its badge without ever replaying withheld popup text.
                let session = json::string(&pending.event, "session");
                if pending.is_read() {
                    if self.accept_chat_focus(&session, &pending.event) {
                        self.chat_read_event(&session, &pending.event);
                    }
                    continue;
                }
                if self.roster_rows.withheld.contains(&session) {
                    pending.event.insert("type".into(), "chat-unread".into());
                }
                self.notification_event(&pending.event);
            }
        }
    }
}
