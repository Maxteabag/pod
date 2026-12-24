//! Wire protocol types, Settings persistence, request builders, response parsers,
//! deep-link parsing, and DLP redaction summaries for `pod-org-host` (`contract/org/SPEC.md`).
//!
//! Pure and network-free so `clarp-core` stays testable without an HTTP runtime;
//! `clarp_net::org::OrgHttpClient` executes these requests and streams room events.


pub mod compliance;
pub mod console;
mod enterprise;
mod http;
mod http_rooms;
mod models;
mod parse;
mod policy_form;
#[cfg(test)]
mod tests;

pub use enterprise::*;
pub use http::OrgApiBuilder;
pub use models::*;
pub use parse::*;
pub use policy_form::*;

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::json::string;
use crate::settings::Settings;
use crate::tr;

// ---- Settings persistence keys

pub const ORG_BASE_URL_KEY: &str = "org/baseUrl";
pub const ORG_ACCESS_TOKEN_KEY: &str = "org/accessToken";
pub const ORG_REFRESH_TOKEN_KEY: &str = "org/refreshToken";
pub const ORG_NAME_KEY: &str = "org/orgName";
pub const ORG_ID_KEY: &str = "org/orgId";
pub const ORG_USER_ID_KEY: &str = "org/userId";
pub const ORG_ROLE_KEY: &str = "org/role";
pub const ORG_DEVICE_ID_KEY: &str = "org/deviceId";
pub const ORG_SCIM_TOKEN_KEY: &str = "org/scimToken";

pub const DEFAULT_ORG_BASE_URL: &str = "http://127.0.0.1:7690";

/// Persisted connection & session state for `pod-org-host`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgConfig {
    pub base_url: String,
    pub access_token: String,
    pub refresh_token: String,
    pub org_name: String,
    pub org_id: String,
    pub user_id: String,
    pub role: String,
    pub device_id: String,
    pub scim_token: String,
}

impl OrgConfig {
    pub fn load(settings: &Settings) -> Self {
        Self {
            base_url: settings.string(ORG_BASE_URL_KEY, ""),
            access_token: settings.string(ORG_ACCESS_TOKEN_KEY, ""),
            refresh_token: settings.string(ORG_REFRESH_TOKEN_KEY, ""),
            org_name: settings.string(ORG_NAME_KEY, ""),
            org_id: settings.string(ORG_ID_KEY, ""),
            user_id: settings.string(ORG_USER_ID_KEY, ""),
            role: settings.string(ORG_ROLE_KEY, ""),
            device_id: settings.string(ORG_DEVICE_ID_KEY, ""),
            scim_token: settings.string(ORG_SCIM_TOKEN_KEY, ""),
        }
    }

    pub fn save(&self, settings: &mut Settings) {
        let base = normalize_org_base_url(&self.base_url);
        settings.set(ORG_BASE_URL_KEY, base);
        // Never persist bearer, refresh, or SCIM secrets in plaintext settings.json;
        // remove any legacy plaintext entries on save.
        settings.remove(ORG_ACCESS_TOKEN_KEY);
        settings.remove(ORG_REFRESH_TOKEN_KEY);
        settings.remove(ORG_SCIM_TOKEN_KEY);
        settings.set(ORG_NAME_KEY, self.org_name.clone());
        settings.set(ORG_ID_KEY, self.org_id.clone());
        settings.set(ORG_USER_ID_KEY, self.user_id.clone());
        settings.set(ORG_ROLE_KEY, self.role.clone());
        if !self.device_id.is_empty() {
            settings.set(ORG_DEVICE_ID_KEY, self.device_id.clone());
        } else {
            settings.remove(ORG_DEVICE_ID_KEY);
        }
    }

    pub fn clear_auth(&mut self, settings: &mut Settings) {
        self.access_token.clear();
        self.refresh_token.clear();
        self.scim_token.clear();
        self.user_id.clear();
        self.role.clear();
        self.device_id.clear();
        settings.remove(ORG_ACCESS_TOKEN_KEY);
        settings.remove(ORG_REFRESH_TOKEN_KEY);
        settings.remove(ORG_SCIM_TOKEN_KEY);
        settings.remove(ORG_USER_ID_KEY);
        settings.remove(ORG_ROLE_KEY);
        settings.remove(ORG_DEVICE_ID_KEY);
    }

    /// Switches `base_url` to `new_url` when different, clearing all active
    /// authentication and SCIM tokens so credentials can never leak to another server.
    pub fn switch_base_url(&mut self, new_url: &str, settings: &mut Settings) -> bool {
        let norm = normalize_org_base_url(new_url);
        if norm.is_empty() || normalize_org_base_url(&self.base_url) == norm {
            return false;
        }
        self.clear_auth(settings);
        self.org_name.clear();
        self.org_id.clear();
        self.base_url = norm;
        self.save(settings);
        true
    }

    /// Returns whether this config has any secret tokens loaded in memory.
    pub fn has_secrets(&self) -> bool {
        !self.access_token.is_empty() || !self.refresh_token.is_empty() || !self.scim_token.is_empty()
    }

    /// Encodes in-memory org secrets as a JSON payload for the OS credential store.
    pub fn encode_secrets(&self) -> String {
        serde_json::json!({
            "access_token": self.access_token,
            "refresh_token": self.refresh_token,
            "scim_token": self.scim_token,
        })
        .to_string()
    }

    /// Hydrates in-memory org secrets from a JSON payload retrieved from the OS credential store.
    pub fn apply_secrets_json(&mut self, raw: &str) -> bool {
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        self.access_token = string(&obj, "access_token");
        self.refresh_token = string(&obj, "refresh_token");
        self.scim_token = string(&obj, "scim_token");
        true
    }

    pub fn effective_base_url(&self) -> String {
        let trimmed = normalize_org_base_url(&self.base_url);
        if trimmed.is_empty() {
            DEFAULT_ORG_BASE_URL.to_owned()
        } else {
            trimmed
        }
    }

    pub fn has_session(&self) -> bool {
        !self.access_token.trim().is_empty()
    }

    pub fn is_org_admin(&self) -> bool {
        matches!(self.role.as_str(), "org_owner" | "org_admin")
    }

    pub fn is_org_owner(&self) -> bool {
        self.role == "org_owner"
    }
}

/// Trims whitespace and trailing slashes from an org server URL.
pub fn normalize_org_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

/// Credential-store key bound to a specific normalized organization server URL.
pub fn org_credential_key(base_url: &str) -> String {
    let norm = normalize_org_base_url(base_url);
    let base = if norm.is_empty() { DEFAULT_ORG_BASE_URL } else { &norm };
    format!("org-session:{base}")
}

/// Computes lowercase hex SHA-256 of `bytes` (used for versioned skills).
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---- Deep-link parser (`pod://org-join?...`)

/// Parsed result of either a raw invite code or a `pod://org-join?...` deep link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgJoinLink {
    pub code: String,
    pub org_id: Option<String>,
    pub server_url: Option<String>,
}

const INVITE_CODES: &[&str] = &["code", "invite", "invite_code"];
const INVITE_ADDRESSES: &[&str] = &["url", "org_url", "server", "base_url", "baseUrl"];

/// Count explicit codes and team addresses, including empty values. Both the
/// protocol handler and the review form must recognize every name we parse.
pub fn org_join_field_counts(link: &Url) -> (usize, usize) {
    let (mut codes, mut addresses) = (0, 0);
    for (key, _) in link.query_pairs() {
        if INVITE_CODES.contains(&key.as_ref()) {
            codes += 1;
        } else if INVITE_ADDRESSES.contains(&key.as_ref()) {
            addresses += 1;
        }
    }
    (codes, addresses)
}

/// Accepts a raw invite code or a `pod://org-join` or legacy `clarp://org-join`
/// link with an optional organization ID and server address.
pub fn parse_org_join_link(input: &str) -> OrgJoinLink {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return OrgJoinLink::default();
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && matches!(parsed.scheme(), "pod" | "clarp")
        && parsed.host_str().is_some_and(|h| h.eq_ignore_ascii_case("org-join"))
    {
        let mut out = OrgJoinLink::default();
        for (k, v) in parsed.query_pairs() {
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match k.as_ref() {
                key if INVITE_CODES.contains(&key) => out.code = val.to_owned(),
                "org_id" | "org" => out.org_id = Some(val.to_owned()),
                key if INVITE_ADDRESSES.contains(&key) => {
                    let candidate = normalize_org_base_url(val);
                    if let Ok(u) = Url::parse(&candidate)
                        && matches!(u.scheme(), "http" | "https")
                        && u.host_str().is_some_and(|h| !h.is_empty())
                        && u.username().is_empty()
                        && u.password().is_none()
                    {
                        out.server_url = Some(candidate);
                    }
                }
                _ => {}
            }
        }
        return out;
    }
    OrgJoinLink {
        code: trimmed.to_owned(),
        org_id: None,
        server_url: None,
    }
}

/// Describe the server's redaction result. The count does not identify the sharing mode.
pub fn format_dlp_redaction_summary(redactions_count: usize, redacted_fields: &[String]) -> String {
    if redactions_count == 0 {
        // i18n: Shared agents, status after sharing when the server reported no redactions
        return tr!("No redactions reported.");
    }
    // i18n: Shared agents, number of redactions reported after sharing
    let count = tr!("Redactions: {}", redactions_count);
    let fields: Vec<_> = redacted_fields.iter().filter(|f| !f.trim().is_empty()).map(|field| {
        match field.as_str() {
            // i18n: Shared agents, field containing a redacted summary
            "summary" => tr!("Summary"),
            // i18n: Shared agents, field containing a redacted name
            "name" => tr!("Agent name"),
            other => {
                let line = other.strip_prefix("transcript[")
                    .and_then(|s| s.strip_suffix("].text"))
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|i| i.checked_add(1));
                match line {
                    // i18n: Shared agents, one-based position in the submitted conversation
                    Some(n) => tr!("Message {}", n),
                    None => other.to_owned(),
                }
            }
        }
    }).collect();
    if fields.is_empty() {
        count
    } else {
        format!("{count}, {}", fields.join(", "))
    }
}

/// What a refused organization request says to the person: the
/// organization's own sentence when it sent one, otherwise a plain sentence
/// for the kind of refusal. Codes and status numbers stay out of it.
pub fn format_api_error(status: u16, body: &str) -> String {
    let (said, code) = match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(reply)) => (string(&reply, "message"), string(&reply, "error")),
        _ => (String::new(), String::new()),
    };
    if code == "stale_revision" {
        return changed_elsewhere();
    }
    if let Some(sentence) = [said, code].into_iter().find(|text| crate::ui_text::is_sentence(text.trim())) {
        return sentence.trim().to_owned();
    }
    match status {
        // i18n: error in Organization: the member's session there has ended
        401 => tr!("Sign in to your organization again."),
        // i18n: error in Organization: the member's role does not allow the action
        403 => tr!("Your role in the organization does not allow this."),
        // i18n: error in Organization: the thing asked for does not exist any more
        404 | 410 => tr!("This was not found in your organization. It may have been deleted."),
        // i18n: error in Organization: the organization's service failed or is starting
        500.. => tr!("Your organization’s service had a problem. Try again."),
        // i18n: error in Organization: the request was refused and no reason was given
        _ => tr!("Your organization could not do this. Check what you entered and try again."),
    }
}

/// The refusal of a change made from an older copy of the same settings.
pub fn changed_elsewhere() -> String {
    // i18n: error in Organization: another person saved the same settings first
    tr!("Someone else changed this at the same time. Load it again, then make your change.")
}
