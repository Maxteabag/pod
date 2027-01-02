//! Signing out takes no connection, so an organization may hear of it later.
//! Until then it counts this computer among the person's devices, and who
//! signs in here again would have to be let in by themselves, on this very
//! computer.

use serde_json::{Value, json};

use crate::json::{integer, string};
use crate::settings::Settings;

use super::http::encode_segment;
use super::{OrgConnection, OrgKey, OrgRefreshResult, Turn, keeps_secrets, parse_refresh};

/// In settings.json for as long as an organization has something to hear.
const WAITING_KEY: &str = "org/goodbyes";

/// By then the organization has forgotten a sign-in that nobody uses.
const MONTH_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// A sign-in that ended here. The tokens that it takes to say so are in the
/// credential store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goodbye {
    pub org: OrgKey,
    pub device: String,
    pub ended_at_ms: i64,
    /// The agent that ended it for the person, and whose words led to it.
    pub by: Option<(String, Turn)>,
}

impl Goodbye {
    /// With its tokens, which nothing else uses any more. None where nobody
    /// was signed in, and at an address where others could read them.
    pub fn to(left: &OrgConnection, now_ms: i64) -> Option<(Self, OrgRefreshResult)> {
        let tokens = OrgRefreshResult { access_token: left.access_token.clone(), refresh_token: left.refresh_token.clone() };
        let heard = tokens != OrgRefreshResult::default() && !left.device_id.is_empty();
        (heard && keeps_secrets(&left.effective_base_url())).then(|| {
            let org = OrgKey::new(&left.org_id, &left.effective_base_url());
            (Self { org, device: left.device_id.clone(), ended_at_ms: now_ms, by: None }, tokens)
        })
    }

    /// The name that its tokens have in the credential store.
    pub fn credential(&self) -> String {
        self.org.credential(&format!("goodbye.{}", encode_segment(&self.device)))
    }

    /// What is kept there.
    pub fn seal(tokens: &OrgRefreshResult) -> String {
        json!({"access_token": tokens.access_token, "refresh_token": tokens.refresh_token}).to_string()
    }

    pub fn unseal(kept: &str) -> Option<OrgRefreshResult> {
        let kept: Value = serde_json::from_str(kept).ok()?;
        Some(parse_refresh(kept.as_object()?)).filter(|tokens| *tokens != OrgRefreshResult::default())
    }

    /// Nobody has to hear it any more.
    pub fn is_over(&self, now_ms: i64) -> bool {
        now_ms - self.ended_at_ms >= MONTH_MS
    }

    /// All that an organization has yet to hear.
    pub fn waiting(settings: &Settings) -> Vec<Self> {
        let lines = settings.get(WAITING_KEY).and_then(Value::as_array);
        lines.into_iter().flatten().filter_map(Self::read).collect()
    }

    /// It goes on with this one after the next start.
    pub fn remember(&self, settings: &mut Settings) {
        self.note(settings, true);
    }

    /// The organization has heard it.
    pub fn forget(&self, settings: &mut Settings) {
        self.note(settings, false);
    }

    fn note(&self, settings: &mut Settings, waits: bool) {
        settings.edit(|values| {
            let mut lines = match values.remove(WAITING_KEY) {
                Some(Value::Array(lines)) => lines,
                _ => Vec::new(),
            };
            lines.retain(|line| Self::read(line).is_some_and(|other| (&other.org, &other.device) != (&self.org, &self.device)));
            if waits {
                let mut line = json!({
                    "org_id": self.org.org_id, "address": self.org.origin,
                    "device": self.device, "ended_at_ms": self.ended_at_ms,
                });
                if let Some((agent, turn)) = &self.by {
                    (line["by_agent"], line["turn"]) = (json!(agent), json!(turn.word()));
                }
                lines.push(line);
            }
            if !lines.is_empty() {
                values.insert(WAITING_KEY.to_owned(), Value::Array(lines));
            }
        });
    }

    fn read(line: &Value) -> Option<Self> {
        let line = line.as_object()?;
        let (address, device) = (string(line, "address"), string(line, "device"));
        let agent = Some(string(line, "by_agent")).filter(|agent| !agent.is_empty());
        (!address.is_empty() && !device.is_empty()).then(|| Self {
            org: OrgKey::new(&string(line, "org_id"), &address),
            device,
            ended_at_ms: integer(line, "ended_at_ms"),
            by: agent.map(|agent| (agent, Turn::named(&string(line, "turn")))),
        })
    }
}
