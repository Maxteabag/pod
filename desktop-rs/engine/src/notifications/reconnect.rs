//! The event stream can reconnect to an upgraded Host while the desktop
//! stays open. Refresh capabilities and verify read semantics before sending selections.

use super::{Change, Engine, Object, Value, json};
use std::time::Duration;

pub(super) const TAG: &str = "notification-features:";

/// A full check supersedes a pending first-stream upload check. They
/// share one generation, request and retry schedule per Host.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Probe {
    Uploads,
    All,
}

impl Engine {
    pub(crate) fn notification_features_stale(&self) -> bool {
        self.notifications.refresh == Some(Probe::All)
    }

    pub(crate) fn live_features_pending(&self) -> bool {
        self.notifications.refresh.is_some()
    }

    pub(super) fn schedule_live_probe(&mut self, probe: Probe) {
        self.notifications.generation = self.notifications.generation.wrapping_add(1);
        self.notifications.refresh = Some(probe);
        self.notifications.probing = false;
        self.notifications.attempts = 0;
    }

    pub(crate) fn invalidate_notification_features(&mut self) {
        if !self.server_info_loaded {
            return;
        }
        // A queued legacy /select can otherwise mark unseen work read
        // after an upgrade. Only a still-current unsent visit can wait for
        // the identity check. A click already waiting there takes priority.
        if let Some(visit) = self.api.cancel_queued_focus()
            && visit.0 == self.selected
            && self.notifications.cursors.pending_selection.is_none()
        {
            self.notifications.cursors.pending_selection = Some(visit);
        }
        self.notifications.routes.cancel_lookups();
        self.schedule_live_probe(Probe::All);
    }

    pub(crate) fn refresh_live_server_info(&mut self) {
        self.retry_notification_features(self.notifications.generation);
    }

    pub(crate) fn retry_notification_features(&mut self, generation: u64) {
        if self.live_features_pending()
            && self.notifications.generation == generation
            && self.server_info_loaded
            && self.connected()
            && !self.notifications.probing
        {
            self.notifications.probing = true;
            // A new stream must not join an earlier, still in-flight GET.
            // Give a silent Host the same retry path as a failed response.
            self.api.get_fresh_with_timeout(
                &format!("{TAG}{generation}"),
                "/server-info",
                self.snapshot_timeout,
            );
        }
    }

    pub(super) fn accept_notification_features(&mut self, tag: &str, info: &Object) {
        if !self.current_probe(tag) {
            return;
        }
        self.notifications.probing = false;
        if json::string(info, "server_id") != self.server_id {
            // Even a media-only probe can discover a replacement Host.
            self.invalidate_notification_features();
            self.notifications.cursors.pending_selection = None;
            self.set_error(&clarp_core::tr!(
                "This address belongs to a different computer."
            ));
            return;
        }
        // A live stream can reconnect across an upgrade or downgrade.
        // This probe has already verified the identity of the chat Host.
        self.live_host_server_info(info);
        self.note_upload_image_offer(info);
        if self.notifications.refresh == Some(Probe::Uploads) {
            // Leave cursor focus, reads and the existing settings request
            // alone. Revisit cached upload rows on this Host only.
            self.notifications.refresh = None;
            self.notifications.attempts = 0;
            self.changes.push(Change::Roster);
            return;
        }
        let previous = self.has_chat_cursors();
        self.notifications_server_info(info);
        if previous != self.has_chat_cursors() {
            // Catch-up may already have decoded a snapshot with the
            // previous feature set. A 304 cannot repair that projection.
            self.api.clear_conditional_etag(crate::SNAPSHOT_PATH);
            self.api
                .clear_conditional_etag(crate::SNAPSHOT_ACTIVE_ONLY_PATH);
            self.force_snapshot();
        }
        self.changes.push(Change::Roster);
    }

    fn current_probe(&self, tag: &str) -> bool {
        self.live_features_pending()
            && self.notifications.probing
            && tag.parse::<u64>() == Ok(self.notifications.generation)
            && self.server_info_loaded
            && self.connected()
    }

    pub(super) fn failed_notification_features(&mut self, tag: &str) {
        if !self.current_probe(tag) {
            return;
        }
        self.notifications.probing = false;
        let delay = Duration::from_secs((1u64 << self.notifications.attempts.min(6)).min(60));
        self.notifications.attempts = self.notifications.attempts.saturating_add(1);
        self.after(
            delay,
            crate::Message::NotificationFeaturesDue(self.notifications.generation),
        );
    }
}

/// A read from an old daemon button cannot cross Host or agent ownership.
/// Older Hosts still use their original request format.
impl Engine {
    /// A click made during the current Host identity check can wait for
    /// that response. Never transfer it to another connection attempt.
    pub fn notification_check(&self, session: &str, host: &str) -> Option<u64> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .notification_check(local, host));
        (self.notification_features_stale()
            && self.connected()
            && self.notifications.probing
            && !host.is_empty()
            && host == self.server_id)
            .then_some(self.notifications.generation)
    }

    pub fn notification_check_finished(&self, session: &str, generation: u64) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .notification_check_finished(local, generation));
        self.connected()
            && !self.notification_features_stale()
            && self.notifications.generation == generation
    }

    pub fn notification_target_matches(&self, session: &str, host: &str, agent: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .notification_target_matches(local, host, agent));
        self.server_info_loaded
            && !self.notification_features_stale()
            && !host.is_empty()
            && host == self.server_id
            && (!self.notifications.action_targets || !agent.is_empty())
            && (agent.is_empty()
                || match self
                    .roster
                    .find(session)
                    .or_else(|| self.verified_route(session))
                {
                    Some(row) => row.agent_id == agent,
                    None => {
                        !self.notifications.action_targets
                            && self
                                .archived
                                .find(session)
                                .is_none_or(|row| row.agent_id == agent)
                    }
                })
    }

    pub fn mute_from_notification(&mut self, session: &str, host: &str, agent: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .mute_from_notification(local, host, agent));
        if !self.notification_target_matches(session, host, agent) || session.is_empty() {
            return;
        }
        let mut body = json!({"session":session,"muted":true});
        if self.notifications.action_targets {
            body["if_agent_id"] = Value::String(agent.to_owned());
        }
        self.api.post_json(
            &format!("agent-setting:{session}"),
            "/agent-mute",
            body,
            None,
        );
    }

    pub fn answer_popup(
        &mut self,
        session: &str,
        target: (&str, &str),
        decision: &str,
        revision: Option<i64>,
        response_type: &str,
        option: &str,
    ) -> bool {
        on_peer!(self.peer_mut(session), |engine, local| engine.answer_popup(
            local,
            target,
            decision,
            revision,
            response_type,
            option
        ));
        let (host, agent) = target;
        if !self.notification_target_matches(session, host, agent)
            || self.owner_ref(decision).is_some()
        {
            return false;
        }
        let Some(question) = self.question(decision) else {
            return false;
        };
        if question.session != session
            || question.notification.host != host
            || question.notification.agent_id != agent
            || self.owner_ref(&question.notification.artifact_id).is_some()
        {
            return false;
        }
        self.answer_local_notification(decision, revision, response_type, option)
    }
}

// Force both arrival orders without relying on the scheduling of a socket
// write relative to the UI pump. The HTTP test covers independent requests.
#[test]
fn superseded_upload_offer_cannot_grant_or_revoke_a_live_route() {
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
    engine.server_id = "one".into();
    engine.server_info_loaded = true;
    engine.connected = true;
    let offer = |on: bool| {
        let features = if on { vec!["upload_image"] } else { vec![] };
        serde_json::json!({"server_id":"one", "capabilities":{"features":features}})
            .as_object()
            .unwrap()
            .clone()
    };
    for enabled in [false, true] {
        engine.schedule_live_probe(Probe::Uploads);
        let old = engine.notifications.generation.to_string();
        engine.notifications.probing = true;
        engine.invalidate_notification_features();
        let current = engine.notifications.generation.to_string();
        engine.notifications.probing = true;
        engine.failed_notification_features(&old);
        assert!(engine.notifications.probing);
        assert_eq!(engine.notifications.attempts, 0);
        engine.accept_notification_features(&old, &offer(!enabled));
        assert_eq!(engine.upload_image_offer("rachel"), None);
        assert!(engine.notifications.probing);
        engine.accept_notification_features(&current, &offer(enabled));
        assert_eq!(engine.upload_image_offer("rachel"), Some(enabled));
        engine.accept_notification_features(&old, &offer(!enabled));
        assert_eq!(engine.upload_image_offer("rachel"), Some(enabled));
    }
}
