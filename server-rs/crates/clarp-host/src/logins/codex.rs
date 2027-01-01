//! Evidence for retrying a refusal of an earlier machine login. Keep only
//! fingerprints and times, in memory, for the attempt that saw this login.

use super::{Digest, Sha256, Value, json, jwt_payload};
use clarp_kernel::failures;

pub(crate) struct CodexLogin {
    membership: [u8; 32],
    access: Option<[u8; 32]>,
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
            expires,
        })
    }

    pub(crate) fn replaced(&self, kind: &str, reason: &str, now: i64) -> bool {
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
        self.access.is_some()
            && current.membership != self.membership
            && current.expires.is_some_and(|at| at > now / 1000)
            && current.access != self.access
    }
}
