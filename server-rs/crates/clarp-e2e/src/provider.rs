//! Untrusted discovery metadata shared by all Pod Providers.
//! A well-formed document grants no authority to enroll a Host or select trust roots.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use url::Url;

pub const DISCOVERY_PATH: &str = "/.well-known/pod-provider.json";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WireManifest")]
pub struct PodProviderManifest {
    pub version: u8,
    /// Opaque, case-sensitive identifier. Never infer capabilities from this value.
    pub provider_id: String,
    pub display_name: String,
    pub control_plane_url: String,
    pub auth: AuthConfig,
    pub billing: Billing,
    pub attestation: AdvertisedAttestation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector_catalog_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    pub methods: Vec<AuthMethod>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oidc: Option<OidcConfig>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Apple,
    Google,
    Passkey,
    OidcSso,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcConfig {
    /// Preserve the exact issuer identifier, including any trailing slash.
    pub issuer: String,
    pub client_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    UserPayg,
    InAppPurchase,
    OrgManagedSeat,
}

impl Billing {
    /// UI hint only. The control plane independently enforces entitlements.
    pub fn show_purchase_ui(self) -> bool {
        !matches!(self, Self::OrgManagedSeat)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvertisedAttestation {
    pub mode: AdvertisedMode,
    /// Discovery link only. Neither the log nor its contents are trust anchors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparency_log_url: Option<String>,
}

/// Deliberately distinct from the provider returned by a verified attestation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvertisedMode {
    AmdSevSnp,
    AzureMaa,
}

impl PodProviderManifest {
    /// Serde runs this on input. Revalidate after editing a manifest in memory.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1
            || self.provider_id.is_empty()
            || self.provider_id.chars().any(space_or_control)
            || self.display_name.trim().is_empty()
            || self.display_name.chars().any(char::is_control)
        {
            return Err(Error::Format);
        }
        https(&self.control_plane_url)?;
        if let Some(url) = &self.connector_catalog_url {
            https(url)?;
        }
        if let Some(url) = &self.attestation.transparency_log_url {
            https(url)?;
        }

        let methods = &self.auth.methods;
        if methods.is_empty()
            || methods
                .iter()
                .enumerate()
                .any(|(i, m)| methods[..i].contains(m))
            || methods.contains(&AuthMethod::OidcSso) != self.auth.oidc.is_some()
        {
            return Err(Error::Format);
        }
        if let Some(oidc) = &self.auth.oidc {
            let issuer = https(&oidc.issuer)?;
            if issuer.query().is_some()
                || oidc.client_id.trim().is_empty()
                || oidc.client_id.chars().any(char::is_control)
            {
                return Err(Error::Format);
            }
        }
        Ok(())
    }
}

fn space_or_control(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

fn https(raw: &str) -> Result<Url> {
    // Reject browser repairs (including stripped tabs, extra slashes and empty userinfo).
    let authority = raw
        .strip_prefix("https://")
        .ok_or(Error::Format)?
        .split(['/', '?', '#'])
        .next()
        .ok_or(Error::Format)?;
    if authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || raw.chars().any(space_or_control)
    {
        return Err(Error::Format);
    }
    let violation = Cell::new(false);
    let url = Url::options()
        .syntax_violation_callback(Some(&|_| violation.set(true)))
        .parse(raw)
        .map_err(|_| Error::Format)?;
    if violation.get()
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Format);
    }
    Ok(url)
}

// Keep validation on the ordinary serde path, including when nested in another document.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireManifest {
    version: u8,
    provider_id: String,
    display_name: String,
    control_plane_url: String,
    auth: AuthConfig,
    billing: Billing,
    attestation: AdvertisedAttestation,
    connector_catalog_url: Option<String>,
}

impl TryFrom<WireManifest> for PodProviderManifest {
    type Error = Error;

    fn try_from(raw: WireManifest) -> Result<Self> {
        let manifest = Self {
            version: raw.version,
            provider_id: raw.provider_id,
            display_name: raw.display_name,
            control_plane_url: raw.control_plane_url,
            auth: raw.auth,
            billing: raw.billing,
            attestation: raw.attestation,
            connector_catalog_url: raw.connector_catalog_url,
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn manifest() -> Value {
        json!({
            "version": 1,
            "provider_id": "tenant-42.example",
            "display_name": "Example Workspace",
            "control_plane_url": "https://control.example:8443/api",
            "auth": {
                "methods": ["apple", "google", "passkey", "oidc_sso"],
                "oidc": {"issuer":"https://login.example/tenant/", "client_id":"public-client"}
            },
            "billing": "org_managed_seat",
            "attestation": {
                "mode": "amd_sev_snp",
                "transparency_log_url": "https://log.example/entries"
            },
            "connector_catalog_url": "https://catalog.example/default.json"
        })
    }

    #[test]
    fn round_trip_preserves_identifiers_and_optional_fields() {
        let mut doc = manifest();
        let mut parsed: PodProviderManifest = serde_json::from_value(doc.clone()).unwrap();
        parsed.validate().unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), doc);
        assert!(!parsed.billing.show_purchase_ui());
        parsed.version = 2;
        assert!(parsed.validate().is_err());

        doc["provider_id"] = json!("opaque-17");
        doc["auth"] = json!({"methods":["passkey"]});
        doc["attestation"] = json!({"mode":"azure_maa"});
        doc.as_object_mut().unwrap().remove("connector_catalog_url");
        for mode in ["user_payg", "in_app_purchase"] {
            doc["billing"] = json!(mode);
            let parsed: PodProviderManifest = serde_json::from_str(&doc.to_string()).unwrap();
            assert!(parsed.billing.show_purchase_ui());
            assert_eq!(serde_json::to_value(parsed).unwrap(), doc);
        }
    }

    #[test]
    fn invalid_identity_and_inconsistent_auth_fail_during_deserialization() {
        for (path, value) in [
            ("/version", json!(2)),
            ("/provider_id", json!("")),
            ("/provider_id", json!(" ambiguous ")),
            ("/display_name", json!("  ")),
            ("/auth/methods", json!([])),
            ("/auth/methods", json!(["passkey"])),
            ("/auth/methods", json!(["oidc_sso", "oidc_sso"])),
            ("/auth/oidc", Value::Null),
            ("/auth/oidc/client_id", json!(" ")),
            (
                "/auth/oidc/issuer",
                json!("https://login.example/?redirect=x"),
            ),
            ("/billing", json!("custom")),
            ("/attestation/mode", json!("disabled")),
        ] {
            let mut doc = manifest();
            *doc.pointer_mut(path).unwrap() = value;
            assert!(
                serde_json::from_value::<PodProviderManifest>(doc).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn all_discovery_urls_require_strict_https() {
        for path in [
            "/control_plane_url",
            "/connector_catalog_url",
            "/attestation/transparency_log_url",
            "/auth/oidc/issuer",
        ] {
            for raw in [
                "http://a.example",
                "https:///a.example",
                "https://",
                "https://@a.example",
                "https://a:b@b.example",
                "https://a.example:99999",
                " https://a.example",
                "https://a.\nexample",
                "https://a.example/a b",
                "https://a.example/\u{2003}",
                "https://a.example/#frag",
                r"https://a.example\b",
                "https://a.example/%zz",
            ] {
                let mut doc = manifest();
                *doc.pointer_mut(path).unwrap() = json!(raw);
                assert!(
                    serde_json::from_value::<PodProviderManifest>(doc).is_err(),
                    "{path} {raw:?}"
                );
            }
        }
    }

    #[test]
    fn discovery_cannot_supply_verification_policy_or_trust_roots() {
        for field in ["ark_sha256", "maa_key", "measurement", "verified", "policy"] {
            let mut doc = manifest();
            doc["attestation"][field] = json!("untrusted");
            assert!(serde_json::from_value::<PodProviderManifest>(doc).is_err());
        }
    }
}
