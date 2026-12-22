//! Pure view-model projection for the Unified Pod Provider & Verify Privacy panel.
//!
//! Zero hardcoded provider brand branches: billing badges, purchase UI visibility,
//! TEE attestation labels, and connector catalog metadata are derived strictly from
//! `PodProviderManifest` and live `/e2e/device-key` state.

use chrono::{DateTime, Local};
use clarp_core::provider::{
    AuthMethod, BillingMode, TeeMode, VerificationStatus, format_micros_usd,
};
use clarp_core::tr;
use clarp_engine::provider::ProviderState;

// i18n-screen: provider-privacy

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderViewModel {
    pub offered: bool,
    pub provider_name: String,
    pub provider_id: String,
    pub provider_url: String,
    pub billing_mode: String,
    pub billing_badge: String,
    pub show_purchase_ui: bool,
    pub balance_label: String,
    pub usage_summary: String,
    pub auth_summary: String,
    pub privacy_status: String,
    pub privacy_badge: String,
    pub privacy_detail: String,
    pub tee_mode_label: String,
    pub measurement_short: String,
    pub vault_alias: String,
    pub vault_fingerprint: String,
    pub vault_generation: String,
    pub vault_unlocked: bool,
    pub vault_hydrated: bool,
    pub verified_timestamp: String,
    pub transparency_log_url: String,
    pub has_connector_catalog: bool,
}

pub fn billing_mode_wire(mode: Option<BillingMode>) -> &'static str {
    match mode {
        Some(BillingMode::UserPayg | BillingMode::InAppPurchase) => "payg",
        Some(BillingMode::OrgManagedSeat) => "org_managed_seat",
        None => "unknown",
    }
}

pub fn billing_badge_label(mode: Option<BillingMode>) -> String {
    match mode {
        Some(BillingMode::UserPayg | BillingMode::InAppPurchase) => {
            // i18n: Provider & Privacy panel, billing badge for pay-as-you-go credit billing
            tr!("PAYG Credits")
        }
        Some(BillingMode::OrgManagedSeat) => {
            // i18n: Provider & Privacy panel, billing badge for organization-managed seat allocation
            tr!("Org Managed Seat")
        }
        None => {
            // i18n: Provider & Privacy panel, fallback badge before provider manifest is loaded
            tr!("Managed Pod")
        }
    }
}

pub fn tee_mode_label(mode: TeeMode) -> String {
    match mode {
        TeeMode::AmdSevSnp => "AMD SEV-SNP".to_owned(),
        TeeMode::AzureMaa => "Azure MAA".to_owned(),
        TeeMode::LocalDockerDev => {
            // i18n: Verify Privacy panel, TEE mode label when running in local Docker dev without hardware enclave
            tr!("Local Docker Dev")
        }
    }
}

fn auth_method_label(method: AuthMethod) -> &'static str {
    match method {
        AuthMethod::Apple => "Apple",
        AuthMethod::Google => "Google",
        AuthMethod::Passkey => "Passkey",
        AuthMethod::OidcSso => "OIDC SSO",
    }
}

fn format_timestamp(ms: Option<i64>) -> String {
    let Some(ts) = ms else {
        return String::new();
    };
    DateTime::from_timestamp_millis(ts)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn short_measurement(measurement: Option<&str>) -> String {
    let Some(hex) = measurement.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    if hex.len() <= 20 {
        hex.to_owned()
    } else {
        format!("{}…{}", &hex[..10], &hex[hex.len() - 8..])
    }
}

pub fn project(state: &ProviderState, host_name: &str) -> ProviderViewModel {
    if !state.offered {
        return ProviderViewModel::default();
    }
    let manifest = state.manifest.as_ref();
    let billing = manifest.map(|m| m.billing);
    let show_purchase_ui = billing.is_some_and(BillingMode::show_purchase_ui);

    let provider_name = manifest
        .map(|m| m.display_name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| host_name.to_owned());
    let provider_id = manifest.map(|m| m.provider_id.clone()).unwrap_or_default();

    let auth_summary = manifest
        .map(|m| {
            m.auth
                .methods
                .iter()
                .map(|method| auth_method_label(*method))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .unwrap_or_default();

    let (balance_label, usage_summary) = match (billing, &state.balance) {
        (Some(BillingMode::OrgManagedSeat), Some(bal)) => {
            let remaining = format_micros_usd(bal.balance_micros);
            let tokens = bal.total_recent_tokens();
            let audio_s = bal.total_recent_audio_seconds();
            (
                // i18n: Provider & Privacy panel, org seat remaining budget
                tr!("Seat allocation · {} remaining", remaining),
                format_usage_line(tokens, audio_s, bal.total_recent_cost_micros()),
            )
        }
        (Some(BillingMode::OrgManagedSeat), None) => (
            // i18n: Provider & Privacy panel, org seat allocation status without consumer purchase UI
            tr!("Managed by your organization"),
            String::new(),
        ),
        (_, Some(bal)) => {
            let balance = format_micros_usd(bal.balance_micros);
            let tokens = bal.total_recent_tokens();
            let audio_s = bal.total_recent_audio_seconds();
            (
                // i18n: Provider & Privacy panel, PAYG credit balance display
                tr!("Balance: {}", balance),
                format_usage_line(tokens, audio_s, bal.total_recent_cost_micros()),
            )
        }
        (_, None) => (
            // i18n: Provider & Privacy panel, placeholder before credit balance is fetched
            tr!("Balance unavailable"),
            String::new(),
        ),
    };

    let (privacy_status, privacy_badge, privacy_detail) = match &state.privacy.status {
        VerificationStatus::Verified => (
            "verified".to_owned(),
            // i18n: Verify Privacy panel, green badge when hardware attestation and device key are verified
            tr!("Verified"),
            // i18n: Verify Privacy panel, detail text when vault key custody is verified
            tr!("Device-wrapped vault key unlocked inside attested session."),
        ),
        VerificationStatus::Tampered(reason) => (
            "tampered".to_owned(),
            // i18n: Verify Privacy panel, warning badge when attestation verification fails or detects tampering
            tr!("Tamper Warning"),
            reason.clone(),
        ),
        VerificationStatus::Unverified => (
            "unverified".to_owned(),
            // i18n: Verify Privacy panel, neutral badge before privacy verification has completed
            tr!("Not Verified"),
            if !state.privacy_error.is_empty() {
                state.privacy_error.clone()
            } else {
                // i18n: Verify Privacy panel, prompt to run live attestation check
                tr!("Run Verify Privacy to inspect live enclave attestation and device-wrapped vault key status.")
            },
        ),
    };

    let device_key = state.privacy.device_key.as_ref();
    let vault_alias = device_key.map(|k| k.alias.clone()).unwrap_or_default();
    let vault_generation = device_key
        .map(|k| format!("v{}", k.generation))
        .unwrap_or_default();
    let vault_unlocked = device_key.is_some_and(|k| k.unlocked);
    let vault_hydrated = device_key.is_some_and(|k| k.hydrated);

    ProviderViewModel {
        offered: true,
        provider_name,
        provider_id,
        provider_url: state.provider_url.clone(),
        billing_mode: billing_mode_wire(billing).to_owned(),
        billing_badge: billing_badge_label(billing),
        show_purchase_ui,
        balance_label,
        usage_summary,
        auth_summary,
        privacy_status,
        privacy_badge,
        privacy_detail,
        tee_mode_label: tee_mode_label(state.privacy.tee_mode),
        measurement_short: short_measurement(state.privacy.measurement.as_deref()),
        vault_alias,
        vault_fingerprint: state.privacy.key_fingerprint.clone(),
        vault_generation,
        vault_unlocked,
        vault_hydrated,
        verified_timestamp: format_timestamp(state.privacy.verified_at_ms),
        transparency_log_url: manifest
            .and_then(|m| m.attestation.transparency_log_url.clone())
            .unwrap_or_default(),
        has_connector_catalog: manifest.is_some_and(|m| m.connector_catalog_url.is_some()),
    }
}

fn format_usage_line(tokens: u64, audio_seconds: u64, cost_micros: i64) -> String {
    if tokens == 0 && audio_seconds == 0 && cost_micros == 0 {
        return String::new();
    }
    let spend = format_micros_usd(cost_micros);
    let tok = tokens.to_string();
    let audio = format!("{audio_seconds}s");
    // i18n: Provider & Privacy panel, recent usage meter summary (tokens, audio seconds, cost)
    tr!("Recent usage: {0} tokens · {1} audio · {2}", tok, audio, spend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::provider::{
        DeviceKeyStatus, PodProviderManifest, ProviderBalance, ProviderReceipt, ProviderUsage,
        evaluate_privacy,
    };
    use serde_json::json;

    fn manifest_with_billing(billing: &str, name: &str) -> PodProviderManifest {
        PodProviderManifest::parse_value(&json!({
            "version": 1,
            "provider_id": "opaque-provider-id",
            "display_name": name,
            "control_plane_url": "https://control.provider.example",
            "auth": { "methods": ["passkey"] },
            "billing": billing,
            "attestation": {
                "mode": "amd_sev_snp",
                "transparency_log_url": "https://log.provider.example"
            },
            "connector_catalog_url": "https://catalog.provider.example/connectors.toml"
        }))
        .unwrap()
    }

    #[test]
    fn self_hosted_projects_empty_unoffered_view_model() {
        let state = ProviderState::default();
        let vm = project(&state, "My Laptop");
        assert!(!vm.offered);
        assert!(vm.provider_name.is_empty());
        assert!(!vm.show_purchase_ui);
    }

    #[test]
    fn payg_vs_org_managed_seat_projection_is_purely_manifest_driven() {
        let balance = ProviderBalance {
            balance_micros: 15_500_000,
            recent: vec![ProviderReceipt {
                usage: ProviderUsage {
                    input_tokens: 1000,
                    output_tokens: 500,
                    tts_chars: 120,
                    stt_seconds: 4,
                    realtime_seconds: 6,
                },
                cost_micros: 250_000,
            }],
        };

        let mut payg_state = ProviderState::default();
        payg_state.offered = true;
        payg_state.manifest = Some(manifest_with_billing("user_payg", "Generic Cloud A"));
        payg_state.balance = Some(balance.clone());
        let payg_vm = project(&payg_state, "Host");
        assert!(payg_vm.offered);
        assert_eq!(payg_vm.provider_name, "Generic Cloud A");
        assert_eq!(payg_vm.billing_mode, "payg");
        assert!(payg_vm.show_purchase_ui);
        assert!(payg_vm.balance_label.contains("$15.50"));
        assert!(payg_vm.usage_summary.contains("1500"));
        assert!(payg_vm.usage_summary.contains("$0.25"));

        let mut org_state = ProviderState::default();
        org_state.offered = true;
        org_state.manifest = Some(manifest_with_billing("org_managed_seat", "Generic Cloud B"));
        org_state.balance = Some(balance);
        let org_vm = project(&org_state, "Host");
        assert!(org_vm.offered);
        assert_eq!(org_vm.provider_name, "Generic Cloud B");
        assert_eq!(org_vm.billing_mode, "org_managed_seat");
        assert!(!org_vm.show_purchase_ui);
        assert!(org_vm.balance_label.contains("$15.50"));
    }

    #[test]
    fn verify_privacy_projection_surfaces_verified_and_tampered_states() {
        let manifest = manifest_with_billing("user_payg", "Generic Cloud");
        let key = DeviceKeyStatus {
            managed: true,
            unlocked: true,
            alias: "pod-user-vault".into(),
            generation: 4,
            hydrated: true,
            unlocked_by_device: Some("desktop".into()),
        };
        let good = "1".repeat(64);
        let bad = "2".repeat(64);

        let mut verified_state = ProviderState::default();
        verified_state.offered = true;
        verified_state.manifest = Some(manifest.clone());
        verified_state.privacy = evaluate_privacy(
            Some(&manifest),
            Some(key.clone()),
            Some(good.clone()),
            Some(good.clone()),
            1_700_000_000_000,
        );
        let verified_vm = project(&verified_state, "Host");
        assert_eq!(verified_vm.privacy_status, "verified");
        assert_eq!(verified_vm.tee_mode_label, "AMD SEV-SNP");
        assert_eq!(verified_vm.vault_generation, "v4");
        assert!(verified_vm.vault_unlocked);
        assert!(!verified_vm.vault_fingerprint.is_empty());
        assert!(!verified_vm.verified_timestamp.is_empty());

        let mut tampered_state = ProviderState::default();
        tampered_state.offered = true;
        tampered_state.manifest = Some(manifest.clone());
        tampered_state.privacy = evaluate_privacy(
            Some(&manifest),
            Some(key),
            Some(bad),
            Some(good),
            1_700_000_000_000,
        );
        let tampered_vm = project(&tampered_state, "Host");
        assert_eq!(tampered_vm.privacy_status, "tampered");
        assert!(tampered_vm.privacy_detail.contains("does not match"));
        assert!(tampered_vm.verified_timestamp.is_empty());
    }
}
