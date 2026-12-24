//! Software update state belongs to the primary connected Host.
use clarp_core::{failure_text, json::Object, tr};
use clarp_net::{HostUpdateStart, HostUpdateStatus};
use serde_json::{Value, from_value};
use std::time::{Duration, Instant};

use crate::{Change, Engine, Message};

// i18n-screen: settings

const CHECK: &str = "host-update-status";
const PATCH: &str = "host-update-auto";
const START: &str = "host-update-start";

#[derive(Debug, Default)]
pub struct HostUpdateState {
    pub supported: bool,
    pub checking: bool,
    pub updating: bool,
    pub auto_update: Option<bool>,
    pub saving_auto_update: bool,
    pub checked: bool,
    pub current_version: String,
    pub latest_version: String,
    pub latest_released_at_ms: Option<i64>,
    pub update_available: bool,
    pub can_update_in_app: bool,
    pub status_message: String,
    pub update_command: String,
    pub error: String,
    starting: bool,
    recheck: bool,
    poll_due: Option<Instant>,
}

impl HostUpdateState {
    fn apply_status(&mut self, status: HostUpdateStatus) {
        self.updating = status.updating.unwrap_or(
            self.updating
                && (status.version.is_empty() || status.version == self.current_version)
                && status.update_available != Some(false),
        );
        self.auto_update = status.auto_update;
        self.supported = true;
        self.checked = status.checked;
        self.current_version = status.version;
        self.latest_version = status.latest_version;
        self.latest_released_at_ms = status.latest_released_at_ms;
        self.update_available = status.checked && status.update_available == Some(true);
        self.can_update_in_app = status
            .can_update_in_app
            .unwrap_or(status.in_app_update_supported);
        self.update_command = status.update_command;
        // An older computer writes about itself in words this app does not
        // use; the page has its own sentence for each state then.
        let said = if clarp_core::ui_text::is_sentence(&status.status_message) {
            status.status_message
        } else {
            String::new()
        };
        if !self.updating || !said.is_empty() {
            self.status_message = said;
        }
    }

    fn apply_start(&mut self, start: HostUpdateStart) {
        self.updating = start.ok && start.updating;
        if !start.latest_version.is_empty() {
            self.latest_version = start.latest_version;
        }
        if start.ok {
            self.status_message = if self.updating {
                // i18n: Settings, Software update, shown while the computer installs an update (Pod is the product name)
                tr!("Updating Pod. This app reconnects by itself when it is done.")
            } else {
                start.message
            };
            if !self.updating {
                self.update_available = false;
            }
        } else {
            self.error = if start.message.is_empty() {
                tr!("Could not start the Pod update.")
            } else {
                start.message
            };
        }
    }
}

impl Engine {
    pub fn host_update(&self) -> &HostUpdateState {
        &self.host_update
    }

    pub(crate) fn reset_host_update(&mut self) {
        self.host_update = HostUpdateState::default();
        self.changes.push(Change::HostUpdate);
    }

    pub(crate) fn host_update_connected(&mut self) {
        if self.peer {
            return;
        }
        if self.host_update.checking
            || self.host_update.starting
            || self.host_update.saving_auto_update
        {
            self.host_update.recheck = true;
        } else {
            self.request_host_update_status(false);
        }
    }

    fn request_host_update_status(&mut self, force: bool) {
        self.host_update.poll_due = None;
        self.host_update.checking = true;
        self.host_update.error.clear();
        self.changes.push(Change::HostUpdate);
        self.api.host_update_status(CHECK, force);
    }

    pub fn check_host_update(&mut self) {
        if self.connected
            && self.host_update.supported
            && !self.host_update.checking
            && !self.host_update.updating
            && !self.host_update.saving_auto_update
        {
            self.request_host_update_status(true);
        }
    }

    pub fn start_host_update(&mut self) {
        let state = &mut self.host_update;
        if !self.connected
            || !state.update_available
            || !state.can_update_in_app
            || state.checking
            || state.updating
            || state.starting
            || state.saving_auto_update
        {
            return;
        }
        state.starting = true;
        state.updating = true;
        state.error.clear();
        state.status_message.clear();
        self.changes.push(Change::HostUpdate);
        self.api.start_host_update(START);
    }

    pub fn set_host_auto_update(&mut self, enabled: bool) {
        let state = &mut self.host_update;
        if !self.connected
            || !state.can_update_in_app
            || state.auto_update.is_none_or(|current| current == enabled)
            || state.checking
            || state.starting
            || state.saving_auto_update
        {
            return;
        }
        state.saving_auto_update = true;
        state.error.clear();
        self.changes.push(Change::HostUpdate);
        self.api.set_host_auto_update(PATCH, enabled);
    }

    pub(crate) fn host_update_poll_due(&mut self, due: Instant) {
        let state = &mut self.host_update;
        if state.poll_due == Some(due) {
            state.poll_due = None;
            if self.connected {
                self.host_update_connected();
            }
        }
    }

    pub(crate) fn host_update_json(&mut self, tag: &str, object: &Object) -> bool {
        match tag {
            CHECK if self.host_update.checking => {
                match from_value::<HostUpdateStatus>(Value::Object(object.clone())) {
                    Ok(status) => {
                        let state = &mut self.host_update;
                        let version_changed = !state.current_version.is_empty()
                            && !status.version.is_empty()
                            && status.version != state.current_version;
                        let was_updating = state.updating;
                        state.apply_status(status);
                        if version_changed || (was_updating && !state.updating) {
                            self.invalidate_notification_features();
                            self.refresh_live_server_info();
                        }
                    }
                    Err(_) => {
                        return self.host_update_failure(
                            tag,
                            &tr!("Could not read the Pod update status."),
                            0,
                        );
                    }
                }
            }
            START if self.host_update.starting => {
                match from_value::<HostUpdateStart>(Value::Object(object.clone())) {
                    Ok(start) => self.host_update.apply_start(start),
                    Err(_) => {
                        return self.host_update_failure(
                            tag,
                            &tr!("Could not read the answer about the Pod update."),
                            0,
                        );
                    }
                }
            }
            PATCH if self.host_update.saving_auto_update => {
                let Some(saved) = object.get("auto_update").and_then(Value::as_bool) else {
                    return self.host_update_failure(
                        tag,
                        &tr!("Could not read the answer about the Pod update."),
                        0,
                    );
                };
                self.host_update.auto_update = Some(saved);
            }
            CHECK | START | PATCH => return true,
            _ => return false,
        }
        self.finish_host_update_request(tag);
        true
    }

    pub(crate) fn host_update_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        match tag {
            CHECK if self.host_update.checking => {
                if matches!(status, 403 | 404) {
                    self.host_update = HostUpdateState {
                        recheck: self.host_update.recheck,
                        ..HostUpdateState::default()
                    };
                } else if self.host_update.supported {
                    // Keep the user's last confirmed status when a refresh fails.
                    self.host_update.error = failure_text::plain(message, status);
                }
            }
            START if self.host_update.starting => {
                let state = &mut self.host_update;
                state.updating = false;
                state.error = failure_text::plain(message, status);
                if matches!(status, 403 | 409) {
                    state.can_update_in_app = false;
                }
            }
            PATCH if self.host_update.saving_auto_update => {
                self.host_update.error = failure_text::plain(message, status);
            }
            CHECK | START | PATCH => return true,
            _ => return false,
        }
        self.finish_host_update_request(tag);
        true
    }

    fn finish_host_update_request(&mut self, tag: &str) {
        if tag == CHECK {
            self.host_update.checking = false;
        } else if tag == START {
            self.host_update.starting = false;
        } else {
            self.host_update.saving_auto_update = false;
        }
        self.changes.push(Change::HostUpdate);
        if std::mem::take(&mut self.host_update.recheck) && self.connected {
            self.request_host_update_status(false);
        } else if self.host_update.updating || self.host_update.auto_update.is_some() {
            let delay = if self.host_update.updating {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(30)
            };
            let due = Instant::now() + delay;
            self.host_update.poll_due = Some(due);
            self.after(delay, Message::HostUpdatePollDue(due));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use serde_json::json;

    fn test_engine() -> Engine {
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: "fixture".into(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    }

    fn reply(engine: &mut Engine, tag: &str, value: serde_json::Value) {
        engine.handle_json(tag, value.as_object().unwrap());
    }

    fn available(engine: &mut Engine) {
        engine.host_update.checking = true;
        reply(
            engine,
            CHECK,
            json!({
                "version": "old", "latest_version": "new", "checked": true,
                "update_available": true, "can_update_in_app": true, "update_command": "install",
            }),
        );
    }

    #[test]
    fn host_update_start_and_reconnect_clear_the_badge_when_the_version_changes() {
        let mut engine = test_engine();
        available(&mut engine);
        engine.connected = true;
        engine.start_host_update();
        engine.host_update_connected(); // Reconnection races the POST response.
        reply(
            &mut engine,
            START,
            json!({"ok": true, "updating": true, "message": "Restarting"}),
        );
        assert!(engine.host_update.updating && engine.host_update.checking);
        assert!(
            engine
                .host_update
                .status_message
                .starts_with("Updating Pod.")
        );
        reply(
            &mut engine,
            CHECK,
            json!({
                "version": "new", "latest_version": "new", "checked": true, "update_available": false
            }),
        );
        assert!(!engine.host_update.updating && !engine.host_update.update_available);
        assert_eq!(engine.host_update.current_version, "new");
    }

    #[test]
    fn host_update_setting_waits_for_ack_and_running_status_overrides_legacy_inference() {
        let mut engine = test_engine();
        engine.connected = true;
        engine.host_update.checking = true;
        reply(
            &mut engine,
            CHECK,
            json!({
                "version": "old", "checked": true, "update_available": true,
                "can_update_in_app": true, "auto_update": false, "updating": true,
            }),
        );
        assert!(engine.host_update.updating);
        engine.start_host_update();
        assert!(!engine.host_update.starting);
        engine.set_host_auto_update(true);
        assert!(engine.host_update.saving_auto_update);
        assert_eq!(engine.host_update.auto_update, Some(false));
        reply(&mut engine, PATCH, json!({"auto_update": true}));
        assert!(!engine.host_update.saving_auto_update);
        assert_eq!(engine.host_update.auto_update, Some(true));
        engine.set_host_auto_update(false);
        engine.handle_failure(PATCH, "offline", 0);
        assert_eq!(engine.host_update.auto_update, Some(true));
        engine.host_update.checking = true;
        reply(
            &mut engine,
            CHECK,
            json!({
                "version": "old", "checked": true, "update_available": true,
                "can_update_in_app": true, "auto_update": true, "updating": false,
            }),
        );
        assert!(!engine.host_update.updating);
    }

    #[test]
    fn host_update_missing_or_forbidden_status_is_quiet_and_drops_previous_badge() {
        let mut engine = test_engine();
        for status in [403, 404] {
            available(&mut engine);
            engine.host_update.checking = true;
            engine.handle_failure(CHECK, "Not available", status);
            assert!(!engine.host_update.supported && !engine.host_update.update_available);
            assert!(!engine.host_update.checking);
            assert!(engine.host_update.error.is_empty() && engine.error().is_empty());
        }
    }

    #[test]
    fn host_update_forbidden_reply_keeps_a_queued_reconnect_check() {
        let mut engine = test_engine();
        engine.connected = true;
        engine.host_update.checking = true;
        engine.host_update_connected();
        engine.handle_failure(CHECK, "Forbidden", 403);
        assert!(engine.host_update.checking);
        assert!(!engine.host_update.supported);
        assert!(engine.host_update.error.is_empty());
        available(&mut engine);
        assert!(engine.host_update.update_available);
    }

    #[test]
    fn host_update_conflict_leaves_the_installer_command_available() {
        let mut engine = test_engine();
        available(&mut engine);
        engine.connected = true;
        engine.start_host_update();
        engine.handle_failure(START, "Use the installer", 409);
        assert!(!engine.host_update.updating && !engine.host_update.can_update_in_app);
        assert!(engine.host_update.update_available);
        assert_eq!(engine.host_update.update_command, "install");
        assert_eq!(engine.host_update.error, "Use the installer");
    }
}
