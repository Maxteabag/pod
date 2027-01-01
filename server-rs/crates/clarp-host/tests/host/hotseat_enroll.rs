//! A real throwaway Host and a CLI stub that only knows invented identities.
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

fn auth(name: &str) -> String {
    let claims = json!({"email":format!("{name}@example.org"),"sub":name});
    json!({"tokens":{"access_token":"fake-access","refresh_token":"fake-refresh","account_id":"shared","id_token":format!("fake.{}.fake",URL_SAFE_NO_PAD.encode(claims.to_string()))}}).to_string()
}

#[test]
fn isolated_codex_enrollment_never_changes_the_live_login() {
    let place = Place::new("add-codex");
    let root = place.root.join("fake codex");
    std::fs::create_dir_all(&root).unwrap();
    let live = root.join("auth.json");
    let cli = place.root.join("fake-codex");
    let hotseat = seat_tool(&place);
    seats_said(&place);
    program(
        &cli,
        r#"#!/bin/sh
set -eu
test "$1" = -c && test "$2" = 'cli_auth_credentials_store="file"' || exit 1
test "$CODEX_HOME" = "$HOME" && test ! -e "$HOME/auth.json" || exit 2
test -z "${CLARP_HOST_TOKEN:-}${OPENAI_API_KEY:-}" || exit 3
printf 'https://auth.openai.com/login/device ABCD-12345 secret-output\n'
here=$(dirname "$0")
while [ ! -f "$here/next" ]; do sleep 0.1; done
cp "$here/next" "$HOME/auth.json"
"#,
    );
    let payload = place.root.join("next");
    std::fs::write(&live, auth("alex")).unwrap();
    let host = place.start_in(
        "owner",
        &["--bundled-seats-tool", hotseat.to_str().unwrap()],
        &[
            ("CODEX_HOME", root.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", cli.to_str().unwrap()),
        ],
    );
    let post = |id: &str, action: &str| {
        host.post(
            "/hotseat/accounts",
            json!({"provider":"codex","id":id,"action":action}),
        )
    };
    for (i, expected) in ["already in use", "changed", "cancelled", "saved"]
        .iter()
        .enumerate()
    {
        let id = format!("add-request-number-{i}");
        let _ = std::fs::remove_file(&payload);
        std::fs::write(&live, auth("alex")).unwrap();
        assert_eq!(post(&id, "start")["status"], "running");
        wait_for("a device challenge", || {
            post(&id, "poll")["user_code"] == "ABCD-12345"
        });
        assert!(!post(&id, "start").to_string().contains("secret-output"));
        if i == 1 {
            std::fs::write(&live, auth("other")).unwrap();
        }
        if i == 2 {
            post(&id, "cancel");
        } else {
            std::fs::write(&payload, auth(if i == 0 { "alex" } else { "work" })).unwrap();
        }
        wait_for("a terminal state", || {
            post(&id, "poll").to_string().contains(expected)
        });
        wait_for("private home cleanup", || {
            !std::fs::read_dir(&root)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(".pod-enroll-"))
        });
        assert_eq!(
            std::fs::read_to_string(&live).unwrap(),
            auth(if i == 1 { "other" } else { "alex" })
        );
        if i != 3 {
            assert!(!root.join("profiles/alex").exists());
        }
    }
    for who in ["alex", "work"] {
        assert_eq!(
            std::fs::read_to_string(root.join(format!("profiles/{who}/auth.json"))).unwrap(),
            auth(who)
        );
    }
    assert_eq!(
        std::fs::read_to_string(root.join("profiles/.current_profile")).unwrap(),
        "alex"
    );
    assert!(!place.root.join("seat-tool.asked").exists());
    let _ = std::fs::remove_file(&payload);
    let id = "changed-saved-profile";
    post(id, "start");
    wait_for("a second challenge", || {
        post(id, "poll")["user_code"] == "ABCD-12345"
    });
    let updated = root.join("profiles/work/auth.json");
    std::fs::write(&updated, auth("rotated")).unwrap();
    std::fs::write(&payload, auth("third")).unwrap();
    wait_for("a changed inventory refusal", || {
        post(id, "poll")["message"]
            .as_str()
            .is_some_and(|s| s.contains("changed"))
    });
    assert!(!root.join("profiles/third").exists());
    assert_eq!(std::fs::read_to_string(updated).unwrap(), auth("rotated"));
    assert_eq!(std::fs::read_to_string(live).unwrap(), auth("alex"));
}

#[cfg(target_os = "linux")]
#[test]
fn isolated_claude_enrollment_preserves_identity_and_creates_hotseat_metadata() {
    let place = Place::new("add-claude");
    let root = place.root.join("fake claude");
    std::fs::create_dir_all(&root).unwrap();
    let creds = r#"{"claudeAiOauth":{"accessToken":"fake","refreshToken":"old"}}"#;
    let identity = r#"{"oauthAccount":{"emailAddress":"alex@example.org","organizationUuid":"old","accountUuid":"first"}}"#;
    std::fs::write(root.join(".credentials.json"), creds).unwrap();
    std::fs::write(root.join(".claude.json"), identity).unwrap();
    let cli = place.root.join("fake-claude");
    program(
        &cli,
        r#"#!/bin/sh
test "$CLAUDE_CONFIG_DIR" = "$HOME" || exit 4
echo 'https://claude.ai/oauth/authorize'
printf 'Paste code here if prompted > '
read code
test "$code" = abc || exit 3
echo '{"claudeAiOauth":{"accessToken":"other","refreshToken":"next"}}' > "$HOME/.credentials.json"
echo '{"oauthAccount":{"emailAddress":"work@example.org","organizationUuid":"new","accountUuid":"second"}}' > "$HOME/.claude.json"
"#,
    );
    let tool = seat_tool(&place);
    let host = place.start_in(
        "owner",
        &["--bundled-seats-tool", tool.to_str().unwrap()],
        &[
            ("CLAUDE_CONFIG_DIR", root.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", cli.to_str().unwrap()),
        ],
    );
    let post = |action: &str| {
        host.post("/hotseat/accounts",json!({"provider":"claude","id":"synthetic-claude-signin","action":action,"code":"abc"}))
    };
    post("start");
    wait_for("Claude code prompt", || {
        post("poll")["awaiting_code"] == true
    });
    post("code");
    wait_for("saved", || post("poll")["status"] == "saved");
    assert_eq!(
        std::fs::read_to_string(root.join(".credentials.json")).unwrap(),
        creds
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".claude.json")).unwrap(),
        identity
    );
    assert_eq!(
        std::fs::read_to_string(root.join("profiles/alex/credentials.json")).unwrap(),
        creds
    );
    let metadata = std::fs::read_to_string(root.join("profiles/work/meta.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&metadata).unwrap()["orgUuid"],
        "new"
    );
}
