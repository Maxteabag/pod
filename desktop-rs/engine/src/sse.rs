//! Server-Sent Events (SSE) stream signal and event dispatching.

use clarp_core::conversation::Conversation;
use clarp_core::json::{self, Object};
use clarp_core::protocol::display_name;
use clarp_core::roster::Roster;
use clarp_net::SseSignal;
use serde_json::Value;

use crate::{Change, Engine, SPEECH_HEARD};

impl Engine {

    pub(crate) fn handle_sse(&mut self, mut signal: SseSignal) {
        // Unlike an ordinary edit, a native discard is authoritative at
        // the current revision. Remove it even if the user closes the
        // canvas before a pending detail read returns.
        if let SseSignal::Event(event) = &signal
            && matches!(event.get("type").and_then(Value::as_str), Some("artifact_updated" | "artifact-updated"))
            && event.get("artifact_type").and_then(Value::as_str) == Some("native_ui")
            && event.get("deleted_at").and_then(Value::as_i64).is_some()
            && let Some(id) = event.get("artifact_id").and_then(Value::as_str).filter(|s| !s.is_empty())
        {
            self.patch_artifact(id, None);
            return;
        }
        if let SseSignal::Event(event) = &mut signal
            && event.get("type").and_then(Value::as_str) == Some("artifact_updated")
        {
            event.insert("type".into(), Value::String("artifact-updated".into()));
        }
        if let SseSignal::Event(event) = &signal {
            let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
            // The durable queue is authoritative, including events racing reconnect.
            if kind == "client_control.command" {
                self.control_revision = self.control_revision.wrapping_add(1);
                return;
            }
            // The core library plays audio with the Updates feed off too.
            if self.playback_place_changed(event) {
                return;
            }
            if kind == clarp_core::artifact_libraries::CHANGED {
                self.artifact_libraries_changed();
                return;
            }
            if !self.features.is_sse_event_allowed(kind) {
                // The core library's open canvas follows its own Host even
                // when the optional Updates feed is off.
                let id = event.get("artifact_id").and_then(Value::as_str).unwrap_or("");
                if kind == "artifact-updated" {
                    self.native_updated(id);
                } else if kind == "artifact-deleted" && self.native_canvas.as_ref().is_some_and(|c| c.id == id) {
                    self.patch_artifact(id, None);
                }
                return;
            }
        }
        self.panels_sse(&signal);
        match signal {
            SseSignal::Connected(connected) => {
                self.control_revision = self.control_revision.wrapping_add(1);
                if self.connected != connected {
                    self.connected = connected;
                    self.changes.push(Change::Connection);
                }
                if connected {
                    // Live at once, or after a catch-up round (`outage.rs`).
                    self.host_update_connected();
                    self.refresh_live_server_info();
                    self.outage_stream_connected();
                } else if self.sse.running() {
                    // Dropped: the stream tries again by itself. The list,
                    // the open chat and any host-updating line stay as they
                    // are for the grace (`outage.rs`); the next snapshot
                    // ends a host-updating line.
                    self.live_stream_dropped();
                    self.viewport_dropped();
                    self.mutate_roster(Roster::stream_dropped);
                    self.invalidate_notification_features();
                    self.outage_stream_dropped();
                } else {
                    // A deliberate stop: the caller already set the state.
                    self.live_stream_dropped();
                    self.viewport_dropped();
                    self.mutate_roster(Roster::mark_transport_unavailable);
                    let sessions: Vec<String> = self.conversations.keys().cloned().collect();
                    for session in sessions {
                        self.with_conversation(&session, Conversation::clear_running_activity);
                    }
                }
            }
            SseSignal::Error(message) => {
                // The first failed open is offline to offline. No
                // Connected(false) transition precedes that error.
                if self.sse.running() && !self.notification_features_stale() {
                    self.invalidate_notification_features();
                }
                // On the way to the Host: quiet for the grace, then the
                // calm out-of-reach treatment; never the raw words.
                eprintln!("Engine: event stream: {message}");
                self.outage_failed(&message);
            }
            SseSignal::Rejected { status, message } => {
                if self.sse.running() && !self.notification_features_stale() {
                    self.invalidate_notification_features();
                }
                // The Host itself refused (a token it no longer knows): stop
                // spinning on 401/403 until re-authentication.
                if matches!(status, 401 | 403) {
                    self.set_avatar_scope(None, false);
                    self.sse.stop();
                }
                self.set_error(&clarp_core::failure_text::plain(&message, status));
                self.error_is_transport = true;
            }
            SseSignal::Event(event) => self.handle_event(&event),
            SseSignal::Resubscribed => {
                self.control_revision = self.control_revision.wrapping_add(1);
                self.refresh_live_server_info();
                self.live_resubscribed();
            }
        }
    }

    pub(crate) fn handle_event(&mut self, event: &Object) {
        if self.roster_rows.awaiting_endpoint {
            return;
        }
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        if kind.starts_with("recording.") { self.recordings_changed(); return; }
        let session = event.get("session").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "agent-focus" | clarp_core::notify_events::CHAT_READ)
            && self.defer_replaced_read(session, event)
        {
            return;
        }
        if matches!(kind, "agent-activity" | "agent-state" | "queue-updated")
            && !self.accepts_row_event(session, event)
        {
            return;
        }
        self.lifecycle_event(kind, session);
        self.send_while_working_event(kind, session, event);
        self.proactive_event(kind, event);
        self.janitor_defaults_event(kind, event);
        match kind {
            "audio" => {
                // A clip for the chat means its voice works again: a later
                // failure may say so once more. Speech is now set up here.
                if !self.settings.boolean(SPEECH_HEARD, false) {
                    self.settings.set(SPEECH_HEARD, true);
                }
                if !session.is_empty() {
                    self.voice_errors_shown.remove(session);
                    self.ensure_conversation(session);
                    self.with_conversation(session, |c| c.set_voice_error(""));
                }
                self.changes.push(Change::Clips(vec![event.clone()]));
            }
            "tts-error" => {
                // Speech that is muted here, or never worked on this desktop
                // (a Host without a voice), is not an error the user asked
                // to hear about; and a chat says it once, not every reply.
                if self.muted || !self.settings.boolean(SPEECH_HEARD, false) || (!session.is_empty() && !self.voice_errors_shown.insert(session.to_owned())) {
                    return;
                }
                let message = event.get("message").and_then(Value::as_str).map_or_else(|| json::string(event, "error"), str::to_owned);
                if session.is_empty() {
                    self.set_error(&message);
                } else {
                    self.ensure_conversation(session);
                    self.with_conversation(session, |c| c.set_voice_error(&message));
                }
            }
            "agent-transit" => self.transit_event(event),
            "agent-roster" => self.roster_event(event),
            clarp_core::availability::HOST_UPDATING_EVENT => self.mutate_roster(|r| r.apply_host_updating(event)),
            "delivery-updated" => {
                // F4: a send's delivery state changed without a new revision;
                // the hint carries no state, so re-read the chat's tail.
                if self.conversations.contains_key(session) {
                    self.request_tail(session, false);
                }
            }
            "transcript-updated" => {
                if self.conversations.contains_key(session) {
                    self.request_delta(session);
                }
                self.refresh_pair_conversations_for(session);
            }
            "live" => self.live_event(event),
            "stream" => self.viewport_stream(event),
            "live-changed" => self.viewport_changed(event),
            "lane-settings-updated" => self.lanes_event(),
            "agent-state" => {
                self.mutate_roster(|r| r.apply_state_event(event));
                self.feedback_state(session, event);
                self.stop_state_event(session, event);
                let state = event.get("kind").and_then(Value::as_str).unwrap_or("");
                // Live items show what the agent does: no placeholder rows.
                if self.live_owns(session) || self.send_feedback(session).is_some() {
                    return;
                }
                let persona = self.roster.find(session).map(|a| display_name(a).to_owned()).unwrap_or_else(|| session.to_owned());
                if state == "thinking" {
                    self.with_conversation(session, |c| c.show_transient_thinking(&persona));
                } else if matches!(state, "tool" | "waiting" | "interrupted" | "done" | "idle" | "stopped") {
                    self.with_conversation(session, Conversation::clear_running_activity);
                }
            }
            "agent-activity" => {
                self.mutate_roster(|r| r.apply_activity_event(event));
                self.roster_rows.activity(session, self.roster.find(session), event);
                self.stop_activity_event(session, event);
                let mut status = event
                    .get("activity_status")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| event.get("status").and_then(Value::as_str).unwrap_or(""));
                if status.is_empty() && clarp_core::protocol::is_busy_state(event.get("state").and_then(Value::as_str).unwrap_or("")) {
                    status = "running";
                }
                let busy = self.roster.find(session).map(|a| a.busy);
                if self.live_owns(session) || self.send_feedback(session).is_some() {
                    // The live items and the status line replace activity rows.
                } else if status != "running" || busy.is_none_or(|b| b) {
                    self.with_conversation(session, |c| c.apply_activity_event(event));
                }
            }
            "agent-focus" => {
                if self.accept_chat_focus(session, event) && self.accepts_row_event(session, event) {
                    self.mutate_roster(|r| r.apply_focus_event(event));
                } else if !self.accepts_cursor_events()
                    || !event.contains_key("chat_cursor")
                    || event.contains_key("decision_id")
                {
                    return;
                }
                // Focus belongs to the current route. An ordered read may
                // still close an old owner's popup after that route changed.
                self.chat_read_event(session, event);
            }
            clarp_core::notify_events::CHAT_READ => self.chat_read_event(session, event),
            clarp_core::notify_events::SETTINGS_CHANGED => self.notification_settings_event(event),
            "queue-updated" => self.mutate_roster(|r| r.apply_queue_event(event)),
            "chat-unread" if !self.notification_events_offered() && !self.has_chat_cursors() => {}
            "user-notification" | "chat-unread" => {
                self.request_snapshot();
                self.notification_event(event);
            }
            "server-version" => {
                let version = json::string(event, "version");
                if !version.is_empty() && version != self.server_version {
                    self.server_version = version;
                    self.invalidate_notification_features();
                    self.refresh_live_server_info();
                    self.changes.push(Change::ServerInfo);
                    self.request_snapshot();
                }
            }
            "remote-action" if event.get("action").and_then(Value::as_str) == Some("stop-agent") => self.stop(),
            // Unknown types are ignored by contract (additive-only).
            _ => {}
        }
    }
}

#[cfg(test)]
mod sse_feature_filter_tests {
    use crate::*;
    use clarp_core::features::FeatureDataRequirement;
    use clarp_core::prefs;
    use serde_json::json;

    fn make_engine(preset: &str) -> Engine {
        let mut settings = Settings::in_memory();
        prefs::set_text(&mut settings, "modulespreset", preset).unwrap();
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings,
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .expect("engine")
    }

    #[test]
    fn control_needs_the_current_primary_offer_and_replays_after_events() {
        let mut engine = make_engine("minimal");
        engine.server_info_loaded = true;
        engine.connected = true;
        let event = json!({"type":"client_control.command","command_id":"ccmd-1"});
        engine.handle_sse(SseSignal::Event(event.as_object().unwrap().clone()));
        assert_eq!(engine.control_revision(), None);
        let info = json!({"capabilities":{"features":["client_control"]}});
        engine.live_host_server_info(info.as_object().unwrap());
        let (generation, before) = engine.control_revision().unwrap();
        engine.handle_sse(SseSignal::Event(event.as_object().unwrap().clone()));
        assert_eq!(engine.control_revision(), Some((generation, before + 1)));
        engine.peer = true;
        assert_eq!(engine.control_revision(), None);
        engine.peer = false;
        engine.live_host_server_info(&Default::default());
        assert_eq!(engine.control_revision(), None);
        engine.live_host_server_info(info.as_object().unwrap());
        engine.set_base_url("https://other.invalid");
        assert_eq!(engine.control_revision(), None);
    }

    #[test]
    fn disabled_features_drop_sse_events_and_clear_data_requirements() {
        let mut engine = make_engine("minimal");
        assert!(!engine.has_data_requirement(FeatureDataRequirement::ArtifactsFeed));
        assert!(!engine.has_data_requirement(FeatureDataRequirement::VoicePlayback));
        assert!(!engine.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities));
        assert!(!engine.is_sse_event_allowed("audio"));
        assert!(!engine.is_sse_event_allowed("tts-error"));
        assert!(!engine.is_sse_event_allowed("notification-settings-changed"));
        assert!(!engine.is_sse_event_allowed("attention-updated"));
        assert!(!engine.is_sse_event_allowed("artifact-updated"));
        assert!(!engine.is_sse_event_allowed("story-updated"));
        assert!(!engine.is_sse_event_allowed("intention-updated"));
        assert!(!engine.is_sse_event_allowed("dashboard-updated"));
        assert!(engine.is_sse_event_allowed("background-job-updated"));
        assert!(engine.is_sse_event_allowed("agent-state"));
        assert!(engine.is_sse_event_allowed("future-additive-event"));

        // Inject Voice audio + tts-error SSE events: must be dropped with zero clips/errors.
        let audio = json!({"type": "audio", "session": "rachel", "url": "/clips/1.mp3"})
            .as_object()
            .unwrap()
            .clone();
        engine.handle_sse(SseSignal::Event(audio));
        assert!(
            !engine.changes.iter().any(|c| matches!(c, Change::Clips(_))),
            "disabled Voice must drop audio SSE events"
        );
        assert!(
            !engine.settings().boolean(SPEECH_HEARD, false),
            "dropped audio event must not mark SPEECH_HEARD"
        );

        // Enable notification_events while in full preset, then disable via minimal preset:
        // incoming notification-settings-changed SSE events must be dropped at the engine gate.
        let mut notify_engine = make_engine("full");
        let server_info = json!({
            "capabilities": { "features": [clarp_core::notify_events::FEATURE] }
        })
        .as_object()
        .unwrap()
        .clone();
        notify_engine.notifications_server_info(&server_info);
        notify_engine.changes.clear();
        prefs::set_text(notify_engine.settings_mut(), "modulespreset", "minimal").unwrap();
        notify_engine.reload_preferences();
        notify_engine.changes.clear();
        let notify_settings = json!({
            "type": clarp_core::notify_events::SETTINGS_CHANGED,
            "events": [{"id": "reply", "default": true, "on": false}],
            "version": 9
        })
        .as_object()
        .unwrap()
        .clone();
        notify_engine.handle_sse(SseSignal::Event(notify_settings));
        assert!(
            !notify_engine.changes.contains(&Change::NotificationSettings),
            "disabled Notifications must drop notification-settings-changed SSE events"
        );

        // Switching preset to full + reloading preferences re-enables Voice SSE handling.
        prefs::set_text(engine.settings_mut(), "modulespreset", "full").unwrap();
        engine.reload_preferences();
        assert!(engine.has_data_requirement(FeatureDataRequirement::VoicePlayback));
        assert!(engine.is_sse_event_allowed("audio"));
        assert!(engine.active_sse_event_kinds().contains("audio"));
        let audio_again = json!({"type": "audio", "session": "rachel", "url": "/clips/2.mp3"})
            .as_object()
            .unwrap()
            .clone();
        engine.handle_sse(SseSignal::Event(audio_again));
        assert!(
            engine.changes.iter().any(|c| matches!(c, Change::Clips(_))),
            "re-enabled Voice must handle audio SSE events"
        );
    }
}
