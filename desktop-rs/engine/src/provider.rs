//! Unified Pod Provider state, manifest discovery (`/.well-known/pod-provider.json`),
//! billing balance (`GET /v1/billing/balance`), and Verify Privacy (`GET /e2e/device-key`).
//!
//! Strictly capability-gated: inactive (`offered == false`) in `self_hosted` mode unless
//! connected to a Host advertising `managed_pod_v1` (Contract 287) or configured with a
//! Provider URL. Zero hardcoded brand branches.

use std::time::{SystemTime, UNIX_EPOCH};

use clarp_core::host_mode::HostModeInfo;
use clarp_core::json::Object;
use clarp_core::provider::{
    AttestationSummary, DeviceKeyStatus, PodProviderManifest, ProviderBalance, VerificationStatus,
    evaluate_privacy,
};
use serde_json::Value;

use crate::{Change, Engine, Message};

pub const SETTING_PROVIDER_URL: &str = "providerUrl";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub(crate) enum Update {
    Manifest {
        sequence: u64,
        result: Result<PodProviderManifest, String>,
    },
    Balance {
        sequence: u64,
        result: Result<ProviderBalance, String>,
    },
}

#[derive(Default)]
pub struct ProviderState {
    /// True only when connected Host advertises `managed_pod_v1` (Contract 287)
    /// OR an explicit Provider URL is configured. Always `false` in plain `self_hosted` mode.
    pub offered: bool,
    pub host_managed_pod_v1: bool,
    pub host_e2e_tunnel_v1: bool,
    pub provider_url: String,
    pub manifest: Option<PodProviderManifest>,
    pub balance: Option<ProviderBalance>,
    pub privacy: AttestationSummary,
    pub loading_manifest: bool,
    pub loading_balance: bool,
    pub verifying_privacy: bool,
    pub error: String,
    pub privacy_error: String,
    pub privacy_modal_open: bool,
    sequence: u64,
    pending_device_key_tag: Option<String>,
}

impl ProviderState {
    pub fn busy(&self) -> bool {
        self.loading_manifest || self.loading_balance || self.verifying_privacy
    }
}

impl Engine {
    pub fn provider(&self) -> &ProviderState {
        &self.provider
    }

    pub fn provider_offered(&self) -> bool {
        self.provider.offered
    }

    pub(crate) fn reset_provider(&mut self) {
        let saved_url = self
            .settings
            .get(SETTING_PROVIDER_URL)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let offered = !saved_url.is_empty();
        self.provider = ProviderState {
            offered,
            provider_url: saved_url,
            sequence: self.provider.sequence.saturating_add(1),
            ..ProviderState::default()
        };
        self.changes.push(Change::Provider);
    }

    pub(crate) fn note_provider_capability(&mut self, info: &Object) {
        let mode = HostModeInfo::from_server_info(info);
        let saved_url = self
            .settings
            .get(SETTING_PROVIDER_URL)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let next_offered = mode.managed_pod_v1 || !saved_url.is_empty();
        let changed = self.provider.host_managed_pod_v1 != mode.managed_pod_v1
            || self.provider.host_e2e_tunnel_v1 != mode.e2e_tunnel_v1
            || self.provider.offered != next_offered
            || self.provider.provider_url != saved_url;
        if changed {
            self.provider.host_managed_pod_v1 = mode.managed_pod_v1;
            self.provider.host_e2e_tunnel_v1 = mode.e2e_tunnel_v1;
            self.provider.provider_url = saved_url;
            self.provider.offered = next_offered;
            if !next_offered {
                self.provider.manifest = None;
                self.provider.balance = None;
                self.provider.privacy = AttestationSummary::default();
                self.provider.privacy_modal_open = false;
                self.provider.error.clear();
                self.provider.privacy_error.clear();
            }
            self.changes.push(Change::Provider);
        }
    }

    /// Configures a Provider URL (empty clears it) and triggers `/.well-known/pod-provider.json`
    /// discovery when non-empty.
    pub fn set_provider_url(&mut self, raw_url: &str) {
        let trimmed = raw_url.trim().to_owned();
        if trimmed.is_empty() {
            self.settings.remove(SETTING_PROVIDER_URL);
        } else {
            self.settings
                .set(SETTING_PROVIDER_URL, Value::String(trimmed.clone()));
        }
        self.provider.provider_url = trimmed.clone();
        self.provider.offered = self.provider.host_managed_pod_v1 || !trimmed.is_empty();
        self.provider.manifest = None;
        self.provider.balance = None;
        self.provider.error.clear();
        self.changes.push(Change::Provider);
        if !trimmed.is_empty() {
            self.discover_provider();
        }
    }

    /// Fetches `/.well-known/pod-provider.json` from the configured Provider URL (or active
    /// Host origin if `managed_pod_v1` is advertised and no separate Provider URL is set).
    pub fn discover_provider(&mut self) {
        if !self.provider.offered || self.provider.loading_manifest {
            return;
        }
        let target = if !self.provider.provider_url.is_empty() {
            self.provider.provider_url.clone()
        } else if !self.base_url.is_empty() {
            self.base_url.clone()
        } else {
            return;
        };
        self.provider.sequence = self.provider.sequence.saturating_add(1);
        let sequence = self.provider.sequence;
        self.provider.loading_manifest = true;
        self.provider.error.clear();
        self.changes.push(Change::Provider);

        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.runtime.spawn(async move {
            let result = clarp_net::provider::discover_manifest(&target).await;
            if sender
                .send(Message::Provider(Update::Manifest { sequence, result }))
                .is_ok()
            {
                wake();
            }
        });
    }

    /// Fetches `GET /v1/billing/balance` from `manifest.control_plane_url`.
    pub fn refresh_provider_balance(&mut self, bearer: &str) {
        if !self.provider.offered || self.provider.loading_balance {
            return;
        }
        let Some(control_plane_url) = self
            .provider
            .manifest
            .as_ref()
            .map(|m| m.control_plane_url.clone())
        else {
            return;
        };
        let token = if bearer.trim().is_empty() {
            self.token.clone()
        } else {
            bearer.trim().to_owned()
        };
        if token.is_empty() {
            return;
        }
        self.provider.sequence = self.provider.sequence.saturating_add(1);
        let sequence = self.provider.sequence;
        self.provider.loading_balance = true;
        self.provider.error.clear();
        self.changes.push(Change::Provider);

        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.runtime.spawn(async move {
            let result = clarp_net::provider::fetch_balance(&control_plane_url, &token).await;
            if sender
                .send(Message::Provider(Update::Balance { sequence, result }))
                .is_ok()
            {
                wake();
            }
        });
    }

    /// Triggers live Verify Privacy read (`GET /e2e/device-key`) against the connected Host.
    pub fn verify_privacy(&mut self) {
        if !self.provider.offered || self.provider.verifying_privacy || !self.connected {
            return;
        }
        self.provider.sequence = self.provider.sequence.saturating_add(1);
        let tag = format!("provider-device-key:{}", self.provider.sequence);
        self.provider.pending_device_key_tag = Some(tag.clone());
        self.provider.verifying_privacy = true;
        self.provider.privacy_error.clear();
        self.changes.push(Change::Provider);
        self.api.get_device_key_status(&tag);
    }

    pub fn set_verify_privacy_open(&mut self, open: bool) {
        if self.provider.privacy_modal_open != open {
            self.provider.privacy_modal_open = open;
            self.changes.push(Change::Provider);
        }
    }

    /// Direct manifest application (also used by tests and offline fixtures).
    pub fn apply_provider_manifest(&mut self, manifest: PodProviderManifest) {
        self.provider.offered = true;
        self.provider.manifest = Some(manifest);
        self.provider.loading_manifest = false;
        self.provider.error.clear();
        self.changes.push(Change::Provider);
    }

    /// Direct balance application (also used by tests).
    pub fn apply_provider_balance(&mut self, balance: ProviderBalance) {
        self.provider.balance = Some(balance);
        self.provider.loading_balance = false;
        self.provider.error.clear();
        self.changes.push(Change::Provider);
    }

    /// Direct Verify Privacy evaluation (also used by tests).
    pub fn apply_device_key_status(
        &mut self,
        status: DeviceKeyStatus,
        measurement: Option<String>,
        expected_measurement: Option<String>,
        timestamp_ms: i64,
    ) {
        self.provider.privacy = evaluate_privacy(
            self.provider.manifest.as_ref(),
            Some(status),
            measurement,
            expected_measurement,
            timestamp_ms,
        );
        self.provider.verifying_privacy = false;
        self.provider.privacy_error.clear();
        self.changes.push(Change::Provider);
    }

    pub(crate) fn provider_update(&mut self, update: Update) {
        match update {
            Update::Manifest { sequence, result } => {
                if sequence != self.provider.sequence {
                    return;
                }
                self.provider.loading_manifest = false;
                match result {
                    Ok(manifest) => {
                        self.provider.manifest = Some(manifest);
                        self.provider.error.clear();
                    }
                    Err(err) => {
                        self.provider.error = err;
                    }
                }
                self.changes.push(Change::Provider);
            }
            Update::Balance { sequence, result } => {
                if sequence != self.provider.sequence {
                    return;
                }
                self.provider.loading_balance = false;
                match result {
                    Ok(balance) => {
                        self.provider.balance = Some(balance);
                        self.provider.error.clear();
                    }
                    Err(err) => {
                        self.provider.error = err;
                    }
                }
                self.changes.push(Change::Provider);
            }
        }
    }

    fn take_device_key_tag(&mut self, tag: &str) -> bool {
        if self
            .provider
            .pending_device_key_tag
            .as_deref()
            .is_some_and(|current| current == tag)
        {
            self.provider.pending_device_key_tag = None;
            self.provider.verifying_privacy = false;
            self.changes.push(Change::Provider);
            true
        } else {
            false
        }
    }

    pub(crate) fn provider_json(&mut self, tag: &str, object: &Object) -> bool {
        if !tag.starts_with("provider-device-key:") {
            return false;
        }
        if !self.take_device_key_tag(tag) {
            return true;
        }
        if let Some(status) = DeviceKeyStatus::from_json(object) {
            let measurement = object
                .get("measurement")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let expected = self.provider.privacy.expected_measurement.clone();
            self.provider.privacy = evaluate_privacy(
                self.provider.manifest.as_ref(),
                Some(status),
                measurement,
                expected,
                now_ms(),
            );
            self.provider.privacy_error.clear();
        } else {
            self.provider.privacy.status =
                VerificationStatus::Tampered("Unexpected /e2e/device-key payload".into());
            self.provider.privacy_error = "Unexpected /e2e/device-key payload".into();
        }
        true
    }

    pub(crate) fn provider_failure(&mut self, tag: &str, detail: &str, status: u16) -> bool {
        if !tag.starts_with("provider-device-key:") {
            return false;
        }
        if self.take_device_key_tag(tag) {
            if status == 403 && detail.contains("e2e_tunnel_required") {
                self.provider.privacy.status = VerificationStatus::Unverified;
                self.provider.privacy_error =
                    "Host requires an attested /e2e/tunnel session for /e2e/device-key".into();
            } else {
                self.provider.privacy_error = detail.to_owned();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::provider::BillingMode;
    use clarp_core::settings::Settings;
    use serde_json::json;

    fn test_engine() -> Engine {
        Engine::new(
            Config {
                base_url: "https://host.example".into(),
                token: "test-token".into(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    }

    #[test]
    fn self_hosted_mode_keeps_provider_ui_completely_inactive() {
        let mut engine = test_engine();
        let self_hosted_info = json!({
            "name": "My Local Host",
            "host_mode": "self_hosted",
            "contract": { "host": 287, "features": { "chat_view": 200 } },
            "capabilities": { "features": ["chat_view"] }
        });
        engine.note_provider_capability(self_hosted_info.as_object().unwrap());
        assert!(!engine.provider_offered());
        assert!(!engine.provider().host_managed_pod_v1);
        engine.verify_privacy();
        assert!(!engine.provider().verifying_privacy);
    }

    #[test]
    fn managed_pod_v1_capability_activates_provider_and_evaluates_privacy() {
        let mut engine = test_engine();
        let managed_info = json!({
            "name": "Cloud Pod",
            "host_mode": "managed",
            "contract": { "host": 287, "features": { "managed_pod_v1": 287, "e2e_tunnel_v1": 270 } },
            "capabilities": { "features": ["managed_pod_v1", "e2e_tunnel_v1"] }
        });
        engine.note_provider_capability(managed_info.as_object().unwrap());
        assert!(engine.provider_offered());
        assert!(engine.provider().host_managed_pod_v1);
        assert!(engine.provider().host_e2e_tunnel_v1);

        let manifest = PodProviderManifest::parse_value(&json!({
            "version": 1,
            "provider_id": "provider-1.example",
            "display_name": "Example Cloud",
            "control_plane_url": "https://cp.example",
            "auth": { "methods": ["passkey"] },
            "billing": "user_payg",
            "attestation": { "mode": "amd_sev_snp" }
        }))
        .unwrap();
        engine.apply_provider_manifest(manifest);
        assert_eq!(
            engine.provider().manifest.as_ref().map(|m| m.billing),
            Some(BillingMode::UserPayg)
        );

        let key = DeviceKeyStatus {
            managed: true,
            unlocked: true,
            alias: "pod-user-vault".into(),
            generation: 2,
            hydrated: true,
            unlocked_by_device: Some("desktop-1".into()),
        };
        let digest = "f".repeat(64);
        engine.apply_device_key_status(key, Some(digest.clone()), Some(digest), 1_700_000_000_000);
        assert_eq!(engine.provider().privacy.status, VerificationStatus::Verified);
    }
}
