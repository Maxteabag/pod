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
                let account = read(&crate::lane::claude::login_file(&home));
                claude(&account["oauthAccount"], &read(&file)["claudeAiOauth"])
            }
            clarp_backend::agy_acp::ID => {
                let root =
                    clarp_backend::agy_acp::profile().unwrap_or_else(|| home.join(".gemini"));
                agy(&root)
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

/// An installed older CLI may share the legacy Google sign-in. Once a
/// native login exists its absence of identity cannot be filled by that file.
pub(super) fn agy(root: &Path) -> Option<Identity> {
    let profile = root.join("antigravity-cli");
    let token = profile.join("antigravity-oauth-token");
    let account = match std::fs::read(token) {
        Ok(bytes) => {
            let login: Value = serde_json::from_slice(&bytes).ok()?;
            word(&login["id_token_email"])?.to_ascii_lowercase()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let nested = profile.join("google_accounts.json");
            let file = if nested.is_file() {
                nested
            } else {
                root.join("google_accounts.json")
            };
            word(&read(&file)["active"])?.to_ascii_lowercase()
        }
        Err(_) => return None,
    };
    Some(Sha256::digest(account.as_bytes()).into())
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
    }

    #[test]
    fn native_antigravity_login_takes_precedence_and_must_name_an_account() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("offer-login-{}", crate::ids::hex(12)));
        let profile = root.join("antigravity-cli");
        std::fs::create_dir(&root)?;
        std::fs::create_dir(&profile)?;
        let token = profile.join("antigravity-oauth-token");
        let write = |id: &str, access: &str| {
            std::fs::write(
                &token,
                json!({"id_token_email":id,"token":access}).to_string(),
            )
        };
        write("one@example.invalid", "first")?;
        let first = agy(&root);
        assert!(first.is_some());
        std::fs::write(
            root.join("google_accounts.json"),
            r#"{"active":"other@example.invalid"}"#,
        )?;
        write("one@example.invalid", "rotated")?;
        assert_eq!(agy(&root), first);
        write("two@example.invalid", "changed")?;
        let second = agy(&root);
        assert!(second.is_some() && second != first);
        write("", "unknown")?;
        assert_eq!(agy(&root), None);
        std::fs::write(&token, "{")?;
        assert_eq!(agy(&root), None);
        std::fs::remove_file(token)?;
        let legacy = agy(&root);
        assert!(legacy.is_some() && legacy != first && legacy != second);
        std::fs::remove_dir_all(root)
    }
}
