//! An event may reach a reconnected stream before the answer about
//! capabilities or before a replacement agent reaches the cached roster.

use super::{Engine, Incoming, Object, decisions::REPLAY_LIMIT, json};

pub(super) struct Pending {
    event: Object,
    /// A snapshot that started before the conflicting event may still
    /// describe the old owner. Require one requested after that event.
    after_snapshot: Option<u64>,
}

impl Pending {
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
    pub(super) fn defer_notification(&mut self, event: &Object, notice: &Incoming) -> bool {
        let owner = json::string(event, "agent_id");
        let conflicting = !owner.is_empty()
            && self
                .roster
                .find(&notice.session)
                .is_some_and(|row| row.agent_id != owner);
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
        // An older snapshot can already name the right agent, with a
        // confirming snapshot still in flight. Keep its queued questions
        // ahead of later questions for the same owner.
        let mut after_snapshot = conflicting.then_some(self.snapshot_generation);
        if !conflicting && !owner.is_empty() && !notice.decision_id.is_empty() {
            after_snapshot = self.notifications.pending.iter().rev().find_map(|p| {
                let after = p.after_snapshot?;
                (p.event.get("session").and_then(|s| s.as_str()) == Some(notice.session.as_str())
                    && p.event.get("agent_id").and_then(|id| id.as_str()) == Some(owner.as_str()))
                .then_some(after)
            });
        }
        if after_snapshot.is_none() && !unnumbered {
            return false;
        }
        let pending = &mut self.notifications.pending;
        if pending.len() >= REPLAY_LIMIT {
            pending.pop_front();
        }
        pending.push_back(Pending {
            event: event.clone(),
            after_snapshot,
        });
        if conflicting {
            // The regular coalesced roster request includes a second
            // pass if a previous snapshot was already in flight.
            self.request_snapshot();
        }
        true
    }

    pub(crate) fn resume_notifications(&mut self, snapshot: Option<u64>) {
        for mut pending in std::mem::take(&mut self.notifications.pending) {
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
            } else if self.notification_host_matches(&pending.event) {
                self.notification_event(&pending.event);
            }
        }
    }
}
