//! Restore read boundaries and apply receipts within their authenticated Host.

use super::*;

impl Engine {
    fn notification_cache(&self) -> Option<clarp_core::transcript_cache::TranscriptCache> {
        let cache = self.transcript_cache.as_ref()?;
        Some(clarp_core::transcript_cache::TranscriptCache::new(cache.root().join("notification-reads")))
    }

    // /server-info identifies the stream before it starts. Use its stable Host
    // identity both for the primary and for the same Host opened as a peer.
    pub(super) fn restore_notification_reads(&mut self) {
        if self.notifications.storage_host == self.server_id {
            return;
        }
        self.notifications.storage_host = self.server_id.clone();
        self.notifications.routes.reset();
        self.notifications.boundaries.clear();
        self.notifications.last_question.clear();
        self.notifications.questions.clear();
        self.notifications.failures.clear();
        self.notifications.answers.clear();
        self.notifications.pending_undo.clear();
        self.notifications.cursors.clear();
        self.notifications.recent = Recent::default();
        self.notifications.decisions = decisions::Notices::default();
        self.notifications.pending.clear();
        self.notifications.unread.clear();
        let Some(cache) = self.notification_cache() else { return };
        let saved = cache.load(&self.server_id, "reads");
        self.notifications.cursors.restore(&saved);
        let history = cache.load(&self.server_id, "decision-notices");
        if history.contains_key("decision_notices") {
            self.notifications.decisions.restore(&history);
        } else if saved.contains_key("decision_notices") {
            self.notifications.decisions.restore(&saved);
            self.save_decision_notices();
        }
        for entry in json::array(&saved, "boundaries") {
            if let Some((owner, row)) = split_owner(entry, 4)
                && let Ok((host, session, epoch, position)) = serde_json::from_value(row)
            {
                self.notifications
                    .boundaries
                    .insert((host, session, epoch, owner), position);
            }
        }
        for entry in json::array(&saved, "unread") {
            if let Some((agent_id, row)) = split_owner(entry, 5)
                && let Ok((session, host, decision, epoch, position)) = serde_json::from_value(row)
            {
                self.notifications
                    .unread
                    .entry(session)
                    .or_default()
                    .insert(
                        UnreadSource {
                            host,
                            agent_id,
                            decision,
                            epoch,
                        },
                        position,
                    );
            }
        }
        self.restore_notification_badges();
    }

    pub(super) fn save_notification_reads(&self) {
        let Some(cache) = self.notification_cache() else { return };
        let state = &self.notifications;
        if state.storage_host.is_empty() {
            return;
        }
        let boundaries = state
            .boundaries
            .iter()
            .map(|((host, session, epoch, agent), pos)| {
                with_owner(json!([host, session, epoch, pos]), agent)
            })
            .collect();
        let unread = state
            .unread
            .iter()
            .flat_map(|(session, entries)| {
                entries.iter().map(move |(source, pos)| {
                    with_owner(
                        json!([session, source.host, source.decision, source.epoch, pos]),
                        &source.agent_id,
                    )
                })
            })
            .collect();
        let mut snapshot = Object::new();
        snapshot.insert("boundaries".into(), Value::Array(boundaries));
        snapshot.insert("unread".into(), Value::Array(unread));
        snapshot.insert("chat_cursors".into(), state.cursors.save());
        snapshot.insert("waiting_chat_reads".into(), state.cursors.save_waiting());
        if let Err(error) = cache.save(&state.storage_host, "reads", &snapshot) {
            eprintln!("Engine: saving notification reads: {error}");
        }
    }

    pub(crate) fn forget_notification_reads(&mut self, extra_hosts: &[String]) {
        if let Some(cache) = self.notification_cache() {
            if !self.notifications.storage_host.is_empty() {
                cache.remove(&self.notifications.storage_host, "reads");
                cache.remove(&self.notifications.storage_host, "decision-notices");
            }
            for host in extra_hosts {
                if !host.is_empty() && host != &self.notifications.storage_host {
                    cache.remove(host, "reads");
                    cache.remove(host, "decision-notices");
                }
            }
        }
        self.notifications = Notifications::default();
    }

    pub(crate) fn restore_notification_badges(&mut self) {
        let mut changed = false;
        self.notifications.unread.retain(|session, entries| {
            let Some(agent) = self.roster.find(session) else { return true };
            let owner = &agent.agent_id;
            // A startup cache can still describe the previous occupant.
            // Only the live list may retire a source or bind a legacy one.
            if !self.restored_from_cache && !owner.is_empty() {
                let before = entries.len();
                entries.retain(|source, _| source.agent_id.is_empty() || source.agent_id == *owner);
                changed |= entries.len() != before;
                if entries.keys().any(|source| source.agent_id.is_empty()) {
                    for (mut source, position) in std::mem::take(entries) {
                        source.agent_id.clone_from(owner);
                        let last = entries.entry(source).or_default();
                        *last = (*last).max(position);
                    }
                    changed = true;
                }
            }
            if entries.keys().any(|source| source.agent_id.is_empty() || source.agent_id == *owner) {
                self.roster.mark_unread(session);
            }
            !entries.is_empty()
        });
        if changed {
            self.save_notification_reads();
        }
        if self.roster.take_changed() {
            self.changes.push(Change::Roster);
        }
    }

    pub(super) fn notification_host(&self) -> &str {
        if self.server_id.is_empty() && self.notifications.identified_scope == Some(self.api.scope()) {
            &self.notifications.storage_host
        } else {
            &self.server_id
        }
    }

    /// SSE and HTTP belong to the authenticated connection. An optional
    /// identity claim can confirm that scope, but cannot choose another one.
    pub(super) fn notification_host_matches(&self, event: &Object) -> bool {
        let host = self.notification_host();
        !host.is_empty()
            && event.get("server_instance_id").is_none_or(|id| id.as_str() == Some(host))
            && event.get("server_id").is_none_or(|id| id.as_str() == Some(host))
    }

    pub(crate) fn accept_chat_focus(&self, session: &str, event: &Object) -> bool {
        let id = json::string(event, "agent_id");
        (!(event.contains_key("server_instance_id") || event.contains_key("server_id"))
            || self.notification_host_matches(event))
            && (id.is_empty() || self.roster.find(session).is_some_and(|r| r.agent_id == id))
    }

    /// Clears local unread state for a chat the user just opened on this Host
    /// (including stale entries from earlier Host epochs or positionless
    /// notifications that an authoritative boundary cannot match).
    pub(crate) fn clear_local_unread(&mut self, session: &str) {
        if session.is_empty() {
            return;
        }
        let mut changed = self.notifications.unread.remove(session).is_some();
        if self.roster.find(session).is_some_and(|a| a.unread) {
            self.mutate_roster(|r| r.clear_unread(session));
            changed = true;
        }
        if changed {
            self.save_notification_reads();
        }
    }

    pub(crate) fn chat_read_event(&mut self, session: &str, event: &Object) {
        let host = self.notification_host().to_owned();
        if session.is_empty() || !self.notification_host_matches(event) {
            return;
        }
        let decision = json::string(event, "decision_id");
        if decision.is_empty()
            && self.accepts_cursor_events()
            && event.contains_key("chat_cursor")
            && !self.accept_cursor_read(session, event)
        {
            return;
        }
        if !self.notifications.offered && !self.has_chat_cursors() {
            return;
        }
        let target = if !decision.is_empty() {
            ReadTarget::Decision(decision)
        } else {
            let Some(mut order) = AlertOrder::parse(event, "read_through_ms", "read_through_seq")
            else {
                return;
            };
            // A legacy read may carry an agent id even while capability
            // negotiation is in flight. Its boundary is session-scoped.
            if !self.accepts_cursor_events()
                || (self.notification_features_stale() && !event.contains_key("chat_cursor"))
            {
                order.agent_id.clear();
            }
            ReadTarget::Through(order)
        };
        self.apply_read(session, host, target);
    }

    /// The Host can replay a large quiet history. Cursor changes should
    /// not serialize and write all those question ids on the UI thread.
    fn save_decision_notices(&self) {
        let Some(cache) = self.notification_cache() else { return };
        let host = &self.notifications.storage_host;
        if host.is_empty() {
            return;
        }
        let snapshot = Object::from_iter([("decision_notices".into(), self.notifications.decisions.save())]);
        if let Err(error) = cache.save(host, "decision-notices", &snapshot) {
            eprintln!("Engine: saving decision notices: {error}");
        }
    }

    pub(super) fn remember_decision(&mut self, session: &str, decision: &str) -> bool {
        let fresh = self.notifications.decisions.remember(session, decision);
        if fresh {
            self.save_decision_notices();
        }
        fresh
    }

    pub(super) fn apply_read(&mut self, session: &str, host: String, target: ReadTarget) {
        if host.is_empty() {
            return;
        }
        if let ReadTarget::Decision(id) = &target {
            self.remember_decision(session, id);
            if self.notifications.last_question.get(session) == Some(id) {
                self.notifications.last_question.remove(session);
            }
        }
        if let ReadTarget::Through(order) = &target {
            let scope = (
                host.clone(),
                session.into(),
                order.epoch.clone(),
                order.agent_id.clone(),
            );
            if self
                .notifications
                .boundaries
                .get(&scope)
                .is_some_and(|saved| *saved >= order.position)
            {
                return;
            }
            self.notifications.boundaries.insert(scope, order.position);
            if self
                .notifications
                .last_question
                .get(session)
                .and_then(|id| self.question(id))
                .is_some_and(|q| {
                    target.covers(q.notification.order.as_ref(), &q.notification.decision_id)
                })
            {
                self.notifications.last_question.remove(session);
            }
        }
        if let Some(unread) = self.notifications.unread.get_mut(session) {
            unread.retain(|source, position| {
                source.host != host
                    || match &target {
                        ReadTarget::Decision(id) => source.decision != *id,
                        ReadTarget::Through(end) => {
                            (!end.agent_id.is_empty() && source.agent_id != end.agent_id)
                                || source.epoch.as_ref() != Some(&end.epoch)
                                || !position.is_some_and(|p| p <= end.position)
                        }
                    }
            });
            let cleared = self.roster.find(session).is_some_and(|agent| {
                !unread.keys().any(|source| {
                    source.agent_id.is_empty() || source.agent_id == agent.agent_id
                })
            });
            if unread.is_empty() {
                self.notifications.unread.remove(session);
            }
            if cleared {
                self.mutate_roster(|r| r.clear_unread(session));
            }
        }
        self.restore_cursor_badge(session);
        self.save_notification_reads();
        self.changes.push(Change::NotificationRead(session.into(), host, target));
    }
}
