//! Keys for reusing a proactive model list. An access token is short-lived,
//! but the same membership keeps the same offers. Nothing here authorizes a turn.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) type Identity = [u8; 32];

pub(super) async fn login(tool: &str) -> Option<Identity> {
    let tool = tool.to_owned();
    tokio::task::spawn_blocking(move || {
        let home = crate::config::home();
        match tool.as_str() {
            // Include the member as well as the workspace, which may be shared.
            "codex" => crate::logins::codex_membership(),
            "claude" => {
                let file = clarp_backend::by_id("claude")?.login_file(&home)?;
                let config = file.parent()?;
                let named = std::env::var_os("CLAUDE_CONFIG_FILE").filter(|name| !name.is_empty());
                let account = if let Some(name) = named {
                    read(Path::new(&name))
                } else if config.join(".claude.json").is_file() {
                    read(&config.join(".claude.json"))
                } else {
                    read(&home.join(".claude.json"))
                };
                claude(&account["oauthAccount"], &read(&file)["claudeAiOauth"])
            }
            clarp_backend::agy_acp::ID => {
                let root =
                    clarp_backend::agy_acp::profile().unwrap_or_else(|| home.join(".gemini"));
                let nested = root.join("antigravity-cli/google_accounts.json");
                let file = if nested.is_file() {
                    nested
                } else {
                    root.join("google_accounts.json")
                };
                active(&read(&file))
            }
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

fn read(file: &Path) -> Value {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn word(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn claude(account: &Value, credentials: &Value) -> Option<Identity> {
    let id = word(&account["accountUuid"]);
    let signed_in = word(&credentials["accountUuid"]);
    if matches!((id,signed_in), (Some(a),Some(b)) if a != b) {
        return None;
    }
    let member = id.or(signed_in)?;
    let organization =
        word(&account["organizationUuid"]).or_else(|| word(&credentials["organizationUuid"]));
    let plan =
        word(&credentials["subscriptionType"]).or_else(|| word(&account["subscriptionType"]));
    Some(Sha256::digest(json!([member, organization, plan]).to_string()).into())
}

fn active(accounts: &Value) -> Option<Identity> {
    Some(Sha256::digest(word(&accounts["active"])?).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_and_entitlement_survive_token_rotation_but_not_a_switch() {
        let account = json!({"accountUuid":"a","organizationUuid":"one"});
        let before = json!({"subscriptionType":"plus","accessToken":"first","expiresAt":5});
        let rotated = json!({"subscriptionType":"plus","accessToken":"second","expiresAt":15});
        let identity = claude(&account, &before);
        assert!(identity.is_some());
        assert_eq!(identity, claude(&account, &rotated));
        assert_ne!(
            identity,
            claude(
                &json!({"accountUuid":"b","organizationUuid":"one"}),
                &rotated
            )
        );
        assert_ne!(
            identity,
            claude(
                &json!({"accountUuid":"a","organizationUuid":"two"}),
                &rotated
            )
        );
        assert_ne!(
            identity,
            claude(&account, &json!({"subscriptionType":"team"}))
        );
        assert_eq!(claude(&account, &json!({"accountUuid":"b"})), None);
        assert_eq!(claude(&Value::Null, &rotated), None);
        assert_eq!(
            active(&json!({"active":"one"})),
            active(&json!({"active":"one","old":["two"]}))
        );
        assert_ne!(
            active(&json!({"active":"one"})),
            active(&json!({"active":"two"}))
        );
    }
}
