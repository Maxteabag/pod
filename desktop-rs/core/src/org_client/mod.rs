//! Wire protocol types, Settings persistence, request builders, response parsers,
//! deep-link parsing, and DLP redaction summaries for `pod-org-host` (`contract/org/SPEC.md`).
//!
//! Pure and network-free so `clarp-core` stays testable without an HTTP runtime;
//! `clarp_net::org::OrgHttpClient` executes these requests and streams room events.


mod calls;
mod changes;
pub mod compliance;
mod connections;
pub mod console;
mod copying;
mod dms;
mod enterprise;
mod events;
mod failure;
mod goodbyes;
mod http;
mod http_rooms;
mod listing;
mod members;
mod models;
mod own_settings;
mod parse;
mod pictures;
mod policy_form;
mod rows;
mod sharing;
#[cfg(test)]
mod tests;

pub use calls::*;
pub use changes::*;
pub use connections::*;
pub use copying::*;
pub use dms::*;
pub(crate) use dms::{chat_to_json, message_to_json};
pub use enterprise::*;
pub use events::*;
pub use failure::OrgFailure;
pub use goodbyes::Goodbye;
pub use http::OrgApiBuilder;
pub(crate) use http::encode_segment;
pub use listing::ArtifactList;
pub use members::*;
pub(crate) use members::picture_link;
pub use models::*;
pub use own_settings::*;
pub use parse::*;
pub use pictures::{OrgTextPart, media_id, split_pictures};
pub use policy_form::*;
pub use rows::{artifact_row, artifact_scope, text_in};
pub use sharing::*;

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::{Host, Url, form_urlencoded};

use crate::json::string;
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

/// Trims whitespace and trailing slashes from an org server URL.
pub fn normalize_org_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

/// The address itself, or that of a server on this computer.
fn address_or_default(raw: &str) -> String {
    let base = normalize_org_base_url(raw);
    if base.is_empty() { DEFAULT_ORG_BASE_URL.to_owned() } else { base }
}

/// Where an older version, which knew one organization, kept its secrets.
pub fn org_credential_key(base_url: &str) -> String {
    format!("org-session:{}", address_or_default(base_url))
}

/// Computes lowercase hex SHA-256 of `bytes` (used for versioned skills).
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What whoever makes an artifact calls it. Where the answer got lost, the same
/// is asked for again under the same name, and the organization makes it once.
/// `turn` is new each time somebody begins to make one. What they choose
/// otherwise after that makes it another.
fn name_for(turn: &str, asked: &serde_json::Map<String, serde_json::Value>) -> String {
    sha256_hex(format!("{turn}\0{}", serde_json::to_string(asked).unwrap_or_default()).as_bytes())
}

/// Whether an invitation code or a sign-in may be sent to this address: only
/// encrypted, or to this computer itself, where nobody else listens.
pub fn keeps_secrets(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| match (url.scheme(), url.host()) {
        ("https", host) => host.is_some(),
        ("http", Some(Host::Domain(name))) => name == "localhost",
        ("http", Some(Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    })
}

// ---- Invitation links (`pod://org-join?...` and `https://.../join#...`)

/// An invitation: its code alone, or a link that also says where it leads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgJoinLink {
    pub code: String,
    pub org_id: Option<String>,
    pub server_url: Option<String>,
}

const INVITE_CODES: &[&str] = &["code", "invite", "invite_code"];
const INVITE_ADDRESSES: &[&str] = &["url", "org_url", "server", "base_url", "baseUrl"];

/// What the organization's own page for joining says: its address without the
/// page, and what stands after the `#`. A browser sends that part to nobody,
/// so a code anywhere else has been told on the way and does not count.
fn join_page(link: &Url) -> Option<(String, &str)> {
    let base = link.path().strip_suffix("/join").filter(|_| link.scheme().starts_with("http"))?;
    let mut address = link.clone();
    address.set_path(base);
    address.set_query(None);
    address.set_fragment(None);
    Some((normalize_org_base_url(address.as_str()), link.fragment()?))
}

/// Count explicit codes and team addresses, including empty values. Both the
/// protocol handler and the review form must recognize every name we parse.
pub fn org_join_field_counts(link: &Url) -> (usize, usize) {
    let page = join_page(link);
    let (mut codes, mut addresses) = (0, usize::from(page.is_some()));
    let fields = page.as_ref().map_or_else(|| link.query().unwrap_or_default(), |(_, fields)| fields);
    for (key, _) in form_urlencoded::parse(fields.as_bytes()) {
        if INVITE_CODES.contains(&key.as_ref()) {
            codes += 1;
        } else if INVITE_ADDRESSES.contains(&key.as_ref()) {
            addresses += 1;
        }
    }
    (codes, addresses)
}

/// Accepts a raw invite code, a `pod://org-join` or legacy `clarp://org-join`
/// link with an optional organization ID and server address, or the address of
/// the organization's page for joining.
pub fn parse_org_join_link(input: &str) -> OrgJoinLink {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return OrgJoinLink::default();
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && matches!(parsed.scheme(), "pod" | "clarp")
        && parsed.host_str().is_some_and(|h| h.eq_ignore_ascii_case("org-join"))
    {
        return fields_of(parsed.query().unwrap_or_default());
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && let Some((address, fields)) = join_page(&parsed)
        && leads_somewhere(&address)
    {
        let found = fields_of(fields);
        if !found.code.is_empty() {
            return OrgJoinLink { server_url: found.server_url.or(Some(address)), ..found };
        }
    }
    OrgJoinLink {
        code: trimmed.to_owned(),
        org_id: None,
        server_url: None,
    }
}

fn leads_somewhere(address: &str) -> bool {
    keeps_secrets(address) && Url::parse(address).is_ok_and(|url| url.username().is_empty() && url.password().is_none())
}

fn fields_of(fields: &str) -> OrgJoinLink {
    let mut out = OrgJoinLink::default();
    for (k, v) in form_urlencoded::parse(fields.as_bytes()) {
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match k.as_ref() {
            key if INVITE_CODES.contains(&key) => out.code = val.to_owned(),
            "org_id" | "org" => out.org_id = Some(val.to_owned()),
            key if INVITE_ADDRESSES.contains(&key) => {
                let candidate = normalize_org_base_url(val);
                if leads_somewhere(&candidate) {
                    out.server_url = Some(candidate);
                }
            }
            _ => {}
        }
    }
    out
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
    // What it says itself of these is for whoever reads its answers.
    let ours = ["stale_revision", "agents_may_not", "host_may_not"].contains(&code.as_str());
    if let Some(sentence) = ours.then(|| failure::said(&code, body)).flatten() {
        return sentence;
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
