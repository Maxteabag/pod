use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::{ApiClient, Body, JsonMode};

const PATH: &str = "/server-update";
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HostUpdateStatus {
    #[serde(alias = "current_version")]
    pub version: String,
    pub auto_update: Option<bool>,
    pub updating: Option<bool>,
    pub latest_version: String,
    /// When the latest release came out; older computers do not say.
    pub latest_released_at_ms: Option<i64>,
    pub checked: bool,
    pub update_available: Option<bool>,
    pub can_update_in_app: Option<bool>,
    pub in_app_update_supported: bool,
    pub update_method: String,
    pub update_command: String,
    pub status_message: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HostUpdateStart {
    pub ok: bool,
    pub updating: bool,
    pub latest_version: String,
    pub message: String,
}

impl ApiClient {
    /// Always read the current installation status, using the Host's release
    /// cache unless the user explicitly asks to refresh it.
    pub fn host_update_status(&self, tag: &str, force: bool) {
        let query: &[(&str, &str)] = if force { &[("force", "1")] } else { &[] };
        self.send_json(
            tag,
            Method::GET,
            PATH,
            query,
            Body::None,
            Some(TIMEOUT),
            JsonMode::Fresh,
        );
    }

    pub fn set_host_auto_update(&self, tag: &str, enabled: bool) {
        self.send_json(
            tag,
            Method::PATCH,
            PATH,
            &[],
            Body::Json(json!({"auto_update": enabled})),
            Some(TIMEOUT),
            JsonMode::Normal,
        );
    }

    pub fn start_host_update(&self, tag: &str) {
        self.post_json(tag, PATH, json!({}), Some(TIMEOUT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_update_parses_nullable_availability_and_both_capability_fields() {
        let pending: HostUpdateStatus = serde_json::from_value(json!({
            "version": "old", "checked": false, "update_available": null,
            "in_app_update_supported": true
        }))
        .unwrap();
        assert_eq!(pending.version, "old");
        assert_eq!(pending.update_available, None);
        assert_eq!(pending.can_update_in_app, None);
        assert!(pending.in_app_update_supported);

        let available: HostUpdateStatus = serde_json::from_value(json!({
            "latest_version": "new", "checked": true, "update_available": true,
            "can_update_in_app": false, "in_app_update_supported": true,
            "update_method": "installer", "update_command": "install"
        }))
        .unwrap();
        assert!(available.checked);
        assert_eq!(available.update_available, Some(true));
        assert_eq!(available.can_update_in_app, Some(false));
        assert_eq!(available.update_method, "installer");
        assert_eq!(available.update_command, "install");
    }

    #[test]
    fn host_update_parses_accepted_and_already_current_starts() {
        for updating in [true, false] {
            let start: HostUpdateStart = serde_json::from_value(json!({
                "ok": true, "updating": updating, "latest_version": "new", "message": "status"
            }))
            .unwrap();
            assert!(start.ok);
            assert_eq!(start.updating, updating);
            assert_eq!(start.latest_version, "new");
            assert_eq!(start.message, "status");
        }
    }
}
