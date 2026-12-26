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
use url::Url;

use crate::{Change, Engine, Message};

pub const SETTING_PROVIDER_URL: &str = "providerUrl";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn at_host(address: &str, base_url: &str) -> bool {
    matches!((Url::parse(address.trim()), Url::parse(base_url.trim())),
        (Ok(address), Ok(base)) if clarp_core::endpoint::same_origin(&address, &base))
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
    // One number for each kind of request: asking for one thing must not
    // drop the answer to another.
    manifest_sequence: u64,
    balance_sequence: u64,
    privacy_sequence: u64,
    balance_asked: bool,
    pending_device_key_tag: Option<String>,
}

impl ProviderState {
    pub fn busy(&self) -> bool {
        self.loading_manifest || self.loading_balance || self.verifying_privacy
    }

    /// The page reads the balance once for each manifest. After a refusal
    /// only the user asks again.
    pub fn balance_due(&self) -> bool {
        self.offered
            && self.manifest.is_some()
            && self.balance.is_none()
            && !self.loading_balance
            && !self.balance_asked
    }

    fn set_manifest(&mut self, manifest: PodProviderManifest) {
        self.manifest = Some(manifest);
        self.balance_asked = false;
        self.loading_manifest = false;
        self.error.clear();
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
            manifest_sequence: self.provider.manifest_sequence.saturating_add(1),
            balance_sequence: self.provider.balance_sequence.saturating_add(1),
            privacy_sequence: self.provider.privacy_sequence.saturating_add(1),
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
        // Nothing still on its way is about the new address.
        self.provider.manifest_sequence = self.provider.manifest_sequence.saturating_add(1);
        self.provider.balance_sequence = self.provider.balance_sequence.saturating_add(1);
        self.provider.loading_manifest = false;
        self.provider.loading_balance = false;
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
        self.provider.manifest_sequence = self.provider.manifest_sequence.saturating_add(1);
        let sequence = self.provider.manifest_sequence;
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
    /// The Host's own token goes only to the Host: a manifest may name any
    /// address, and that one gets the given bearer or no request.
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
        self.provider.balance_asked = true;
        let token = if !bearer.trim().is_empty() {
            bearer.trim().to_owned()
        } else if at_host(&control_plane_url, &self.base_url) {
            self.token.clone()
        } else {
            String::new()
        };
        if token.is_empty() {
            return;
        }
        self.provider.balance_sequence = self.provider.balance_sequence.saturating_add(1);
        let sequence = self.provider.balance_sequence;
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
        self.provider.privacy_sequence = self.provider.privacy_sequence.saturating_add(1);
        let tag = format!("provider-device-key:{}", self.provider.privacy_sequence);
        self.provider.pending_device_key_tag = Some(tag.clone());
        self.provider.verifying_privacy = true;
        self.provider.privacy_error.clear();
        self.changes.push(Change::Provider);
        self.api.get_device_key_status(&tag);
    }

    /// Direct manifest application (also used by tests and offline fixtures).
    pub fn apply_provider_manifest(&mut self, manifest: PodProviderManifest) {
        self.provider.offered = true;
        self.provider.set_manifest(manifest);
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
                if sequence != self.provider.manifest_sequence {
                    return;
                }
                self.provider.loading_manifest = false;
                match result {
                    Ok(manifest) => self.provider.set_manifest(manifest),
                    Err(err) => {
                        self.provider.error = err;
                    }
                }
                self.changes.push(Change::Provider);
            }
            Update::Balance { sequence, result } => {
                if sequence != self.provider.balance_sequence {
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
            // i18n: Privacy and connectors page, why the privacy check failed
            let why = clarp_core::tr!("The computer's answer about the access key could not be read");
            self.provider.privacy.status = VerificationStatus::Tampered(why.clone());
            self.provider.privacy_error = why;
        }
        true
    }

    pub(crate) fn provider_failure(&mut self, tag: &str, message: &str, status: u16, detail: &str) -> bool {
        if !tag.starts_with("provider-device-key:") {
            return false;
        }
        if self.take_device_key_tag(tag) {
            if status == 403 && message.contains("e2e_tunnel_required") {
                self.provider.privacy.status = VerificationStatus::Unverified;
                self.provider.privacy_error =
                    // i18n: Provider & Privacy, error: this device’s key could not be checked over the current connection
                    clarp_core::tr!("This computer only shows its key over a private connection.");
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

    fn manifest(control_plane_url: &str) -> PodProviderManifest {
        PodProviderManifest::parse_value(&json!({
            "version": 1,
            "provider_id": "provider-1.example",
            "display_name": "Example Cloud",
            "control_plane_url": control_plane_url,
            "auth": { "methods": ["passkey"] },
            "billing": "user_payg",
            "attestation": { "mode": "amd_sev_snp" }
        }))
        .unwrap()
    }

    fn managed_engine() -> Engine {
        let mut engine = crate::connection::forget_order::idle_engine("https://host.example");
        let info = json!({
            "host_mode": "managed",
            "contract": { "host": 287, "features": { "managed_pod_v1": 287 } },
            "capabilities": { "features": ["managed_pod_v1"] }
        });
        engine.note_provider_capability(info.as_object().unwrap());
        engine.connected = true;
        engine
    }

    /// The page asks for both when it opens; it stayed busy for good.
    #[test]
    fn a_privacy_check_does_not_drop_the_manifest_asked_for_with_it() {
        let mut engine = managed_engine();
        engine.discover_provider();
        let sequence = engine.provider.manifest_sequence;
        engine.verify_privacy();
        engine.provider_update(Update::Manifest {
            sequence,
            result: Ok(manifest("https://cp.example")),
        });
        assert!(engine.provider().manifest.is_some());
        let tag = engine.provider.pending_device_key_tag.clone().unwrap();
        engine.provider_failure(&tag, "", 500, "no");
        assert!(!engine.provider().busy());
    }

    #[test]
    fn the_hosts_token_goes_to_no_other_address_and_a_refusal_is_not_repeated() {
        let mut engine = managed_engine();
        engine.apply_provider_manifest(manifest("https://cp.example"));
        assert!(engine.provider().balance_due());
        engine.refresh_provider_balance("");
        assert!(!engine.provider().loading_balance, "no request without a credential for it");
        assert!(!engine.provider().balance_due());

        engine.apply_provider_manifest(manifest("https://host.example"));
        assert!(engine.provider().balance_due());
        engine.refresh_provider_balance("");
        assert!(engine.provider().loading_balance);
        let sequence = engine.provider.balance_sequence;
        engine.provider_update(Update::Balance { sequence, result: Err("refused".into()) });
        assert!(!engine.provider().balance_due());
        // The button still asks.
        engine.refresh_provider_balance("");
        assert!(engine.provider().loading_balance);
    }

    #[test]
    fn an_answer_about_the_last_address_is_dropped() {
        let mut engine = managed_engine();
        engine.set_provider_url("https://one.example");
        let sequence = engine.provider.manifest_sequence;
        engine.set_provider_url("https://two.example");
        engine.provider_update(Update::Manifest { sequence, result: Ok(manifest("https://one.example")) });
        assert!(engine.provider().manifest.is_none());
        assert!(engine.provider().loading_manifest, "the second address is being read");
    }
}
