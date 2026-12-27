//! Pure view-model projection for the Unified Pod Provider & Verify Privacy panel.
//!
//! Zero hardcoded provider brand branches: billing badges, purchase UI visibility,
//! TEE attestation labels, and connector catalog metadata are derived strictly from
//! `PodProviderManifest` and live `/e2e/device-key` state.

use chrono::{DateTime, Local};
use clarp_core::provider::{BillingMode, TeeMode, VerificationStatus, format_micros_usd};
use clarp_core::tr;
use clarp_engine::provider::ProviderState;

// i18n-screen: provider-privacy

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderViewModel {
    pub offered: bool,
    pub provider_name: String,
    pub provider_url: String,
    pub billing_mode: String,
    pub billing_badge: String,
    pub show_purchase_ui: bool,
    pub balance_label: String,
    pub usage_summary: String,
    pub privacy_status: String,
    pub privacy_badge: String,
    pub privacy_detail: String,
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
            // i18n: Privacy and connectors panel, billing label for pay-as-you-go credit billing
            tr!("Pay as you go")
        }
        Some(BillingMode::OrgManagedSeat) => {
            // i18n: Privacy and connectors panel, billing label for organization-managed seat allocation
            tr!("Paid by your organization")
        }
        None => {
            // i18n: Privacy and connectors panel, fallback badge before provider manifest is loaded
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
            tr!("Local development, no protected hardware")
        }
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

/// The technical proof behind the privacy check, one fact to a line, for the
/// clipboard: whoever asks for it needs it whole.
pub fn verification_details(state: &ProviderState) -> String {
    let privacy = &state.privacy;
    let key = privacy.device_key.as_ref();
    let log = state
        .manifest
        .as_ref()
        .and_then(|m| m.attestation.transparency_log_url.clone());
    let facts = [
        // i18n: copied proof of the privacy check: the kind of protected hardware
        (tr!("Hardware"), tee_mode_label(privacy.tee_mode)),
        // i18n: copied proof of the privacy check: identifies the encryption key
        (tr!("Key fingerprint"), privacy.key_fingerprint.clone()),
        // i18n: copied proof of the privacy check: the encryption key's name and generation
        (
            tr!("Key"),
            key.map(|k| format!("{} v{}", k.alias, k.generation))
                .unwrap_or_default(),
        ),
        // i18n: copied proof of the privacy check: a hash of the software that runs
        (
            tr!("Software measurement"),
            privacy.measurement.clone().unwrap_or_default(),
        ),
        // i18n: copied proof of the privacy check: when it was made
        (tr!("Verified at"), format_timestamp(privacy.verified_at_ms)),
        // i18n: copied proof of the privacy check: address of the public log
        (tr!("Transparency log"), log.unwrap_or_default()),
    ];
    facts
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(label, value)| format!("{label}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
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
    let (balance_label, usage_summary) = match (billing, &state.balance) {
        (Some(BillingMode::OrgManagedSeat), Some(bal)) => {
            let remaining = format_micros_usd(bal.balance_micros);
            let tokens = bal.total_recent_tokens();
            let audio_s = bal.total_recent_audio_seconds();
            (
                // i18n: Privacy and connectors panel, org seat remaining budget
                tr!("Seat allocation: {} remaining", remaining),
                format_usage_line(tokens, audio_s, bal.total_recent_cost_micros()),
            )
        }
        (Some(BillingMode::OrgManagedSeat), None) => (
            // i18n: Privacy and connectors panel, org seat allocation status without consumer purchase UI
            tr!("Managed by your organization"),
            String::new(),
        ),
        (_, Some(bal)) => {
            let balance = format_micros_usd(bal.balance_micros);
            let tokens = bal.total_recent_tokens();
            let audio_s = bal.total_recent_audio_seconds();
            (
                // i18n: Privacy and connectors panel, PAYG credit balance display
                tr!("Balance: {}", balance),
                format_usage_line(tokens, audio_s, bal.total_recent_cost_micros()),
            )
        }
        (_, None) => (
            // i18n: Privacy and connectors panel, placeholder before credit balance is fetched
            tr!("Balance unavailable"),
            String::new(),
        ),
    };

    let (privacy_status, privacy_badge, privacy_detail) = match &state.privacy.status {
        VerificationStatus::Verified => (
            "verified".to_owned(),
            // i18n: Privacy and connectors page, result of the check: the computer runs on protected hardware and holds the user's own key
            tr!("Verified private"),
            String::new(),
        ),
        VerificationStatus::Tampered(reason) => (
            "tampered".to_owned(),
            // i18n: Privacy and connectors page, result of the check: it failed or found that something was changed
            tr!("Privacy check failed"),
            reason.clone(),
        ),
        VerificationStatus::Unverified => (
            "unverified".to_owned(),
            // i18n: Privacy and connectors page, the check has not been made, or the computer gave no proof of protected hardware
            tr!("Not verified"),
                state.privacy_error.clone(),
        ),
    };

    ProviderViewModel {
        offered: true,
        provider_name,
        provider_url: state.provider_url.clone(),
        billing_mode: billing_mode_wire(billing).to_owned(),
        billing_badge: billing_badge_label(billing),
        show_purchase_ui,
        balance_label,
        usage_summary,
        privacy_status,
        privacy_badge,
        privacy_detail,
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
    // i18n: Privacy and connectors panel, recent usage meter summary (tokens, audio seconds, cost)
    tr!("Recent usage: {0} tokens, {1} audio, {2}", tok, audio, spend)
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
        assert_eq!(verified_vm.privacy_badge, "Verified private");
        assert!(verified_vm.privacy_detail.is_empty());
        let proof = verification_details(&verified_state);
        assert!(proof.contains("AMD SEV-SNP") && proof.contains("pod-user-vault v4"));
        assert!(proof.contains(&good) && proof.contains("https://log.provider.example"));

        // The same unlocked key without hardware proof.
        let mut unproven_state = ProviderState::default();
        unproven_state.offered = true;
        unproven_state.manifest = Some(manifest.clone());
        unproven_state.privacy =
            evaluate_privacy(Some(&manifest), Some(key.clone()), None, None, 1_700_000_000_000);
        let unproven_vm = project(&unproven_state, "Host");
        assert_eq!(unproven_vm.privacy_status, "unverified");
        assert_eq!(unproven_vm.privacy_badge, "Not verified");
        assert!(!verification_details(&unproven_state).contains("Verified at"));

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
        assert!(!verification_details(&tampered_state).contains("Verified at"));
    }
}
