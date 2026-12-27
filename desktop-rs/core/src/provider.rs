//! Unified Pod Provider discovery (`/.well-known/pod-provider.json`),
//! billing/usage ledger models, and Verify Privacy attestation evaluation.
//!
//! Zero brand-specific branches: every Provider difference is declarative via
//! `PodProviderManifest` (`billing`, `auth`, `attestation`, `connector_catalog_url`).

use std::cell::Cell;

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::json::{self, Object};

pub const DISCOVERY_PATH: &str = "/.well-known/pod-provider.json";
pub const CONTRACT_MANAGED_POD_V1: u64 = 287;
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Format(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(msg) => f.write_str(msg),
        }
    }
}

/// Untrusted discovery metadata shared by all Pod Providers (`version == 1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodProviderManifest {
    pub version: u8,
    pub provider_id: String,
    pub display_name: String,
    pub control_plane_url: String,
    pub auth: AuthConfig,
    pub billing: BillingMode,
    pub attestation: AdvertisedAttestation,
    pub connector_catalog_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    pub methods: Vec<AuthMethod>,
    pub oidc: Option<OidcConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthMethod {
    Apple,
    Google,
    Passkey,
    OidcSso,
}

impl AuthMethod {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "apple" => Some(Self::Apple),
            "google" => Some(Self::Google),
            "passkey" => Some(Self::Passkey),
            "oidc_sso" => Some(Self::OidcSso),
            _ => None,
        }
    }

    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
            Self::Passkey => "passkey",
            Self::OidcSso => "oidc_sso",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BillingMode {
    UserPayg,
    InAppPurchase,
    OrgManagedSeat,
}

impl BillingMode {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "user_payg" => Some(Self::UserPayg),
            "in_app_purchase" => Some(Self::InAppPurchase),
            "org_managed_seat" => Some(Self::OrgManagedSeat),
            _ => None,
        }
    }

    /// UI hint only. The control plane independently enforces entitlements.
    pub fn show_purchase_ui(self) -> bool {
        !matches!(self, Self::OrgManagedSeat)
    }

    pub fn is_org_managed_seat(self) -> bool {
        matches!(self, Self::OrgManagedSeat)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvertisedAttestation {
    pub mode: AdvertisedMode,
    pub transparency_log_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdvertisedMode {
    AmdSevSnp,
    AzureMaa,
}

impl AdvertisedMode {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "amd_sev_snp" => Some(Self::AmdSevSnp),
            "azure_maa" => Some(Self::AzureMaa),
            _ => None,
        }
    }
}

impl PodProviderManifest {
    pub fn parse_str(raw: &str) -> Result<Self, ManifestError> {
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::Format("manifest exceeds size limit".into()));
        }
        let value: Value = serde_json::from_str(raw)
            .map_err(|e| ManifestError::Format(format!("invalid JSON: {e}")))?;
        Self::parse_value(&value)
    }

    pub fn parse_value(value: &Value) -> Result<Self, ManifestError> {
        let obj = value
            .as_object()
            .ok_or_else(|| ManifestError::Format("manifest must be a JSON object".into()))?;
        reject_unknown_keys(
            obj,
            &[
                "version",
                "provider_id",
                "display_name",
                "control_plane_url",
                "auth",
                "billing",
                "attestation",
                "connector_catalog_url",
            ],
            "manifest",
        )?;

        let version = obj
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| ManifestError::Format("missing or invalid version".into()))?;
        let provider_id = required_string(obj, "provider_id")?;
        let display_name = required_string(obj, "display_name")?;
        let control_plane_url = required_string(obj, "control_plane_url")?;

        let auth_obj = obj
            .get("auth")
            .and_then(Value::as_object)
            .ok_or_else(|| ManifestError::Format("missing auth object".into()))?;
        reject_unknown_keys(auth_obj, &["methods", "oidc"], "auth")?;
        let raw_methods = auth_obj
            .get("methods")
            .and_then(Value::as_array)
            .ok_or_else(|| ManifestError::Format("missing auth.methods array".into()))?;
        let mut methods = Vec::with_capacity(raw_methods.len());
        for entry in raw_methods {
            let s = entry
                .as_str()
                .ok_or_else(|| ManifestError::Format("auth method must be a string".into()))?;
            let method = AuthMethod::from_wire(s)
                .ok_or_else(|| ManifestError::Format(format!("unknown auth method: {s}")))?;
            methods.push(method);
        }
        let oidc = match auth_obj.get("oidc") {
            None | Some(Value::Null) => None,
            Some(Value::Object(o)) => {
                reject_unknown_keys(o, &["issuer", "client_id"], "auth.oidc")?;
                Some(OidcConfig {
                    issuer: required_string(o, "issuer")?,
                    client_id: required_string(o, "client_id")?,
                })
            }
            Some(_) => return Err(ManifestError::Format("auth.oidc must be an object".into())),
        };

        let billing_raw = required_string(obj, "billing")?;
        let billing = BillingMode::from_wire(&billing_raw)
            .ok_or_else(|| ManifestError::Format(format!("unknown billing mode: {billing_raw}")))?;

        let att_obj = obj
            .get("attestation")
            .and_then(Value::as_object)
            .ok_or_else(|| ManifestError::Format("missing attestation object".into()))?;
        // Discovery metadata only — reject any attempt to supply trust roots or verification policy.
        reject_unknown_keys(att_obj, &["mode", "transparency_log_url"], "attestation")?;
        let mode_raw = required_string(att_obj, "mode")?;
        let mode = AdvertisedMode::from_wire(&mode_raw)
            .ok_or_else(|| ManifestError::Format(format!("unknown attestation mode: {mode_raw}")))?;
        let transparency_log_url = optional_string(att_obj, "transparency_log_url")?;

        let connector_catalog_url = optional_string(obj, "connector_catalog_url")?;

        let manifest = Self {
            version,
            provider_id,
            display_name,
            control_plane_url,
            auth: AuthConfig { methods, oidc },
            billing,
            attestation: AdvertisedAttestation {
                mode,
                transparency_log_url,
            },
            connector_catalog_url,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.version != 1
            || self.provider_id.is_empty()
            || self.provider_id.chars().any(space_or_control)
            || self.display_name.trim().is_empty()
            || self.display_name.chars().any(char::is_control)
        {
            return Err(ManifestError::Format(
                "invalid manifest identity or version".into(),
            ));
        }
        validate_strict_https(&self.control_plane_url)?;
        if let Some(url) = &self.connector_catalog_url {
            validate_strict_https(url)?;
        }
        if let Some(url) = &self.attestation.transparency_log_url {
            validate_strict_https(url)?;
        }
        let methods = &self.auth.methods;
        if methods.is_empty()
            || methods
                .iter()
                .enumerate()
                .any(|(i, m)| methods[..i].contains(m))
            || methods.contains(&AuthMethod::OidcSso) != self.auth.oidc.is_some()
        {
            return Err(ManifestError::Format("inconsistent auth methods".into()));
        }
        if let Some(oidc) = &self.auth.oidc {
            let issuer = validate_strict_https(&oidc.issuer)?;
            if issuer.query().is_some()
                || oidc.client_id.trim().is_empty()
                || oidc.client_id.chars().any(char::is_control)
            {
                return Err(ManifestError::Format("invalid OIDC config".into()));
            }
        }
        Ok(())
    }
}

fn space_or_control(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

fn required_string(obj: &Object, key: &str) -> Result<String, ManifestError> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ManifestError::Format(format!("missing string field {key}")))
}

fn optional_string(obj: &Object, key: &str) -> Result<Option<String>, ManifestError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ManifestError::Format(format!(
            "field {key} must be a string"
        ))),
    }
}

fn reject_unknown_keys(obj: &Object, allowed: &[&str], scope: &str) -> Result<(), ManifestError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ManifestError::Format(format!(
                "unexpected field {scope}.{key}"
            )));
        }
    }
    Ok(())
}

pub fn validate_strict_https(raw: &str) -> Result<Url, ManifestError> {
    let authority = raw
        .strip_prefix("https://")
        .ok_or_else(|| ManifestError::Format("URL must use https://".into()))?
        .split(['/', '?', '#'])
        .next()
        .ok_or_else(|| ManifestError::Format("missing URL authority".into()))?;
    if authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || raw.chars().any(space_or_control)
    {
        return Err(ManifestError::Format("invalid HTTPS URL".into()));
    }
    let violation = Cell::new(false);
    let url = Url::options()
        .syntax_violation_callback(Some(&|_| violation.set(true)))
        .parse(raw)
        .map_err(|_| ManifestError::Format("malformed HTTPS URL".into()))?;
    if violation.get()
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ManifestError::Format("invalid HTTPS URL".into()));
    }
    Ok(url)
}

/// Builds the discovery URL (`<origin>/.well-known/pod-provider.json`) from a user-entered
/// Provider URL. Allows `https://` and loopback `http://` (for local Docker dev).
pub fn discovery_url_for(raw: &str) -> Option<Url> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(space_or_control) {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    let is_https = url.scheme() == "https";
    let is_loopback_http = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"));
    if (!is_https && !is_loopback_http)
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.join(DISCOVERY_PATH).ok()
}

// ---- Billing & Usage Ledger (`GET /v1/billing/balance`) -------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProviderUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tts_chars: u64,
    pub stt_seconds: u64,
    pub realtime_seconds: u64,
}

impl ProviderUsage {
    pub fn from_json(obj: &Object) -> Self {
        Self {
            input_tokens: obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
            output_tokens: obj.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
            tts_chars: obj.get("tts_chars").and_then(Value::as_u64).unwrap_or(0),
            stt_seconds: obj.get("stt_seconds").and_then(Value::as_u64).unwrap_or(0),
            realtime_seconds: obj
                .get("realtime_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        }
    }

    pub fn total_tokens(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn total_audio_seconds(self) -> u64 {
        self.stt_seconds.saturating_add(self.realtime_seconds)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderReceipt {
    pub usage: ProviderUsage,
    pub cost_micros: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderBalance {
    pub balance_micros: i64,
    pub recent: Vec<ProviderReceipt>,
}

impl ProviderBalance {
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let balance_micros = obj.get("balance_micros").and_then(Value::as_i64)?;
        let recent = obj
            .get("recent")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|item| ProviderReceipt {
                        usage: item
                            .get("usage")
                            .and_then(Value::as_object)
                            .map(ProviderUsage::from_json)
                            .unwrap_or_default(),
                        cost_micros: item.get("cost_micros").and_then(Value::as_i64).unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            balance_micros,
            recent,
        })
    }

    pub fn total_recent_cost_micros(&self) -> i64 {
        self.recent
            .iter()
            .fold(0_i64, |acc, r| acc.saturating_add(r.cost_micros))
    }

    pub fn total_recent_tokens(&self) -> u64 {
        self.recent
            .iter()
            .fold(0_u64, |acc, r| acc.saturating_add(r.usage.total_tokens()))
    }

    pub fn total_recent_audio_seconds(&self) -> u64 {
        self.recent.iter().fold(0_u64, |acc, r| {
            acc.saturating_add(r.usage.total_audio_seconds())
        })
    }
}

/// Formats micro-USD (`1_000_000` == `$1.00`) for display.
pub fn format_micros_usd(micros: i64) -> String {
    let negative = micros < 0;
    let abs = micros.unsigned_abs();
    let cents = (abs + 5_000) / 10_000;
    let dollars = cents / 100;
    let rem = cents % 100;
    if negative {
        format!("-${dollars}.{rem:02}")
    } else {
        format!("${dollars}.{rem:02}")
    }
}

// ---- Verify Privacy (`GET /e2e/device-key` + SEV-SNP / MAA) ---------------

/// Non-secret status returned by `GET /e2e/device-key` over `/e2e/tunnel`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceKeyStatus {
    pub managed: bool,
    pub unlocked: bool,
    pub alias: String,
    pub generation: u64,
    pub hydrated: bool,
    pub unlocked_by_device: Option<String>,
}

impl DeviceKeyStatus {
    pub fn from_json(obj: &Object) -> Option<Self> {
        let managed = obj.get("managed")?.as_bool()?;
        let unlocked = obj.get("unlocked")?.as_bool()?;
        let alias = json::string(obj, "alias");
        let generation = obj.get("generation").and_then(Value::as_u64).unwrap_or(0);
        let hydrated = obj.get("hydrated").and_then(Value::as_bool).unwrap_or(false);
        let unlocked_by_device = obj
            .get("unlocked_by_device")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some(Self {
            managed,
            unlocked,
            alias,
            generation,
            hydrated,
            unlocked_by_device,
        })
    }

    /// Deterministic non-secret fingerprint of the device-wrapped vault key metadata.
    pub fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"pod-device-key-v1:");
        hasher.update(self.alias.as_bytes());
        hasher.update(b":");
        hasher.update(self.generation.to_le_bytes());
        if let Some(device) = &self.unlocked_by_device {
            hasher.update(b":");
            hasher.update(device.as_bytes());
        }
        let digest = hasher.finalize();
        format!(
            "{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}",
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7]
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TeeMode {
    AmdSevSnp,
    AzureMaa,
    #[default]
    LocalDockerDev,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VerificationStatus {
    #[default]
    Unverified,
    Verified,
    Tampered(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttestationSummary {
    pub tee_mode: TeeMode,
    pub measurement: Option<String>,
    pub expected_measurement: Option<String>,
    pub device_key: Option<DeviceKeyStatus>,
    pub key_fingerprint: String,
    pub verified_at_ms: Option<i64>,
    pub status: VerificationStatus,
}

fn is_valid_hex_measurement(raw: &str) -> bool {
    let trimmed = raw.trim();
    matches!(trimmed.len(), 64 | 96) && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Evaluates live `/e2e/device-key` + optional hardware attestation measurement
/// against the manifest's advertised mode and optional pinned measurement.
///
/// `Verified` needs hardware proof: a measurement that matches the pinned one.
/// An unlocked device key, or a measurement the Host reports with nothing pinned
/// to hold it against, proves nothing about the hardware and stays `Unverified`.
pub fn evaluate_privacy(
    manifest: Option<&PodProviderManifest>,
    device_key: Option<DeviceKeyStatus>,
    measurement: Option<String>,
    expected_measurement: Option<String>,
    now_ms: i64,
) -> AttestationSummary {
    let key_fingerprint = device_key
        .as_ref()
        .map(DeviceKeyStatus::fingerprint)
        .unwrap_or_default();

    let clean_measurement = measurement
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let clean_expected = expected_measurement
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let tee_mode = if clean_measurement.is_some() {
        match manifest.map(|m| m.attestation.mode) {
            Some(AdvertisedMode::AmdSevSnp) => TeeMode::AmdSevSnp,
            Some(AdvertisedMode::AzureMaa) => TeeMode::AzureMaa,
            None => TeeMode::AmdSevSnp,
        }
    } else {
        TeeMode::LocalDockerDev
    };

    let status = if let Some(ref actual) = clean_measurement {
        if !is_valid_hex_measurement(actual) {
            // i18n: Privacy and connectors page, why the privacy check failed
            VerificationStatus::Tampered(crate::tr!("Invalid hardware attestation measurement format"))
        } else if clean_expected.as_ref().is_some_and(|expected| actual != expected) {
            VerificationStatus::Tampered(
                // i18n: Privacy and connectors page, why the privacy check failed: the hardware is not the one that was approved
                crate::tr!("Hardware attestation measurement does not match pinned policy"),
            )
        } else if clean_expected.is_some() && device_key.as_ref().is_some_and(|k| k.managed && k.unlocked) {
            VerificationStatus::Verified
        } else {
            VerificationStatus::Unverified
        }
    } else if clean_expected.is_some() {
        // i18n: Privacy and connectors page, why the privacy check failed
        VerificationStatus::Tampered(crate::tr!("Expected hardware attestation proof was missing"))
    } else {
        VerificationStatus::Unverified
    };

    let verified_at_ms = matches!(status, VerificationStatus::Verified).then_some(now_ms);
    AttestationSummary {
        tee_mode,
        measurement: clean_measurement,
        expected_measurement: clean_expected,
        device_key,
        key_fingerprint,
        verified_at_ms,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_manifest(billing: &str) -> Value {
        json!({
            "version": 1,
            "provider_id": "provider-alpha.example",
            "display_name": "Alpha Cloud Pod",
            "control_plane_url": "https://control.alpha.example/api",
            "auth": {
                "methods": ["passkey", "oidc_sso"],
                "oidc": { "issuer": "https://login.alpha.example/", "client_id": "pub-client" }
            },
            "billing": billing,
            "attestation": {
                "mode": "amd_sev_snp",
                "transparency_log_url": "https://log.alpha.example/entries"
            },
            "connector_catalog_url": "https://catalog.alpha.example/connectors.toml"
        })
    }

    #[test]
    fn manifest_parses_payg_and_org_managed_seat_without_brand_branches() {
        let payg = PodProviderManifest::parse_value(&sample_manifest("user_payg")).unwrap();
        assert_eq!(payg.billing, BillingMode::UserPayg);
        assert!(payg.billing.show_purchase_ui());
        assert!(!payg.billing.is_org_managed_seat());

        let iap = PodProviderManifest::parse_value(&sample_manifest("in_app_purchase")).unwrap();
        assert!(iap.billing.show_purchase_ui());

        let org = PodProviderManifest::parse_value(&sample_manifest("org_managed_seat")).unwrap();
        assert_eq!(org.billing, BillingMode::OrgManagedSeat);
        assert!(!org.billing.show_purchase_ui());
        assert!(org.billing.is_org_managed_seat());
    }

    #[test]
    fn manifest_rejects_untrusted_attestation_fields_and_http_urls() {
        let mut tampered = sample_manifest("user_payg");
        tampered["attestation"]["ark_sha256"] = json!("deadbeef");
        assert!(PodProviderManifest::parse_value(&tampered).is_err());

        let mut insecure = sample_manifest("user_payg");
        insecure["control_plane_url"] = json!("http://control.alpha.example");
        assert!(PodProviderManifest::parse_value(&insecure).is_err());
    }

    #[test]
    fn balance_and_micros_formatting_match_ledger_schema() {
        let doc = json!({
            "balance_micros": 12_345_000,
            "recent": [
                {
                    "cost_micros": 150_000,
                    "usage": { "input_tokens": 1200, "output_tokens": 800, "tts_chars": 40, "stt_seconds": 5, "realtime_seconds": 10 }
                }
            ]
        });
        let balance = ProviderBalance::from_json(&doc).unwrap();
        assert_eq!(format_micros_usd(balance.balance_micros), "$12.35");
        assert_eq!(format_micros_usd(-500_000), "-$0.50");
        assert_eq!(balance.total_recent_tokens(), 2000);
        assert_eq!(balance.total_recent_audio_seconds(), 15);
        assert_eq!(balance.total_recent_cost_micros(), 150_000);
    }

    #[test]
    fn verify_privacy_distinguishes_verified_unverified_and_tampered() {
        let manifest = PodProviderManifest::parse_value(&sample_manifest("user_payg")).unwrap();
        let unlocked = DeviceKeyStatus {
            managed: true,
            unlocked: true,
            alias: "pod-user-vault".into(),
            generation: 3,
            hydrated: true,
            unlocked_by_device: Some("dev-laptop".into()),
        };
        let good_hex = "a".repeat(64);
        let bad_hex = "b".repeat(64);

        let verified = evaluate_privacy(
            Some(&manifest),
            Some(unlocked.clone()),
            Some(good_hex.clone()),
            Some(good_hex.clone()),
            1_700_000_000_000,
        );
        assert_eq!(verified.status, VerificationStatus::Verified);
        assert_eq!(verified.tee_mode, TeeMode::AmdSevSnp);
        assert_eq!(verified.verified_at_ms, Some(1_700_000_000_000));
        assert!(!verified.key_fingerprint.is_empty());

        let tampered = evaluate_privacy(
            Some(&manifest),
            Some(unlocked.clone()),
            Some(bad_hex),
            Some(good_hex),
            1_700_000_000_000,
        );
        assert!(matches!(tampered.status, VerificationStatus::Tampered(_)));
        assert_eq!(tampered.verified_at_ms, None);

        // An unlocked key without hardware proof is not a verified computer.
        let no_hardware = evaluate_privacy(
            Some(&manifest),
            Some(unlocked.clone()),
            None,
            None,
            1_700_000_000_000,
        );
        assert_eq!(no_hardware.status, VerificationStatus::Unverified);
        assert_eq!(no_hardware.tee_mode, TeeMode::LocalDockerDev);
        assert_eq!(no_hardware.verified_at_ms, None);

        // Neither is a measurement with nothing pinned to hold it against.
        let unpinned = evaluate_privacy(
            Some(&manifest),
            Some(unlocked),
            Some("a".repeat(64)),
            None,
            1_700_000_000_000,
        );
        assert_eq!(unpinned.status, VerificationStatus::Unverified);
        assert_eq!(unpinned.verified_at_ms, None);

        let locked = evaluate_privacy(
            Some(&manifest),
            Some(DeviceKeyStatus {
                managed: true,
                unlocked: false,
                alias: "pod-user-vault".into(),
                generation: 0,
                hydrated: false,
                unlocked_by_device: None,
            }),
            None,
            None,
            1_700_000_000_000,
        );
        assert_eq!(locked.status, VerificationStatus::Unverified);
    }
}
