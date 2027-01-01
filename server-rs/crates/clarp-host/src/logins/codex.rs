//! Evidence for retrying a refusal of an earlier machine login. Keep only
//! fingerprints and times, in memory, for the attempt that saw this login.

use super::{Digest, Sha256, Value, json, jwt_payload};
use clarp_kernel::failures;

/// Model availability follows the membership across token renewals.
pub(crate) fn codex_membership() -> Option<[u8; 32]> {
    CodexLogin::current().map(|login| login.membership)
}

pub(crate) struct CodexLogin {
    membership: [u8; 32],
    access: Option<[u8; 32]>,
    refresh: Option<[u8; 32]>,
    refreshed: Option<jiff::Timestamp>,
    expires: Option<i64>,
}

impl CodexLogin {
    pub(crate) fn current() -> Option<Self> {
        let file = crate::past::codex_home(&crate::config::home()).join("auth.json");
        let login: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        Self::read(&login)
    }

    fn read(login: &Value) -> Option<Self> {
        let tokens = &login["tokens"];
        let workspace = tokens["account_id"].as_str().filter(|s| !s.is_empty())?;
        let claims = jwt_payload(tokens["id_token"].as_str()?)?;
        let member = claims["https://api.openai.com/auth"]["chatgpt_user_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| claims["sub"].as_str().filter(|s| !s.is_empty()))?;
        let token = |name: &str| tokens[name].as_str().filter(|s| !s.is_empty());
        let access = token("access_token");
        let expires = access.and_then(jwt_payload).and_then(|v| v["exp"].as_i64());
        Some(Self {
            membership: Sha256::digest(json!([workspace, member]).to_string()).into(),
            access: access.map(|s| Sha256::digest(s).into()),
            refresh: token("refresh_token").map(|s| Sha256::digest(s).into()),
            refreshed: login["last_refresh"].as_str().and_then(|s| s.parse().ok()),
            expires,
        })
    }

    pub(crate) fn replaced(&self, kind: &str, reason: &str, now: i64, first: bool) -> bool {
        // These two Codex outcomes are ambiguous without a change of user
        // or workspace. In particular a genuine policy error must stand.
        let across_switch = matches!(
            reason.trim().trim_end_matches('.'),
            "Account credentials changed during refresh"
                | "Fatal error: application network policy is unavailable"
                | "application network policy is unavailable"
        );
        if !matches!(kind, failures::AUTH | failures::USAGE_LIMIT) && !across_switch {
            return false;
        }
        let Some(current) = Self::current() else {
            return false;
        };
        if kind == failures::USAGE_LIMIT {
            return current.membership != self.membership;
        }
        if self.access.is_none() || current.access.is_none() || current.access == self.access {
            return false;
        }
        if current.membership != self.membership {
            // An idle profile can have an expired access token. Codex
            // renews it when it first uses the newly selected account.
            return current.refresh.is_some() || current.expires.is_some_and(|at| at > now / 1000);
        }
        // A new token for the same user does not lift a usage limit. Only
        // the loser of a refresh race should follow the winner's generation.
        first
            && kind == failures::AUTH
            && current.expires.is_some_and(|at| at > now / 1000)
            && self.refresh.is_some()
            && current.refresh.is_some()
            && current.refresh != self.refresh
            && current
                .refreshed
                .zip(self.refreshed)
                .is_some_and(|(new, old)| new > old)
    }
}
