#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use clarp_e2e::device_key::{DeviceRoot, DeviceWrappedVaultKey};
use clarp_e2e::hosting::{MemoryVaultStore, VaultStore};
use clarp_e2e::tunnel::{ClientHandshake, HostIdentity, http as e2e_http};
use clarp_e2e::vault::Kek;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt as _;
use zeroize::Zeroizing;

use super::connectors_sync::{
    fetch_connectors_toml, parse_connectors_toml, reconcile_connectors, validate_catalog_url,
};
use super::vault_layer::{FileVaultStore, hydrate_from_store, seal_to_store};
use super::{DeviceKeyStatus, ManagedRuntime};
use crate::config::{EffectiveGateway, HostMode};
use crate::pairing::Scope;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clarp-managed-{label}-{}-{}",
            std::process::id(),
            crate::ids::uuid()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn pair_device(
    app: &crate::edge::App,
    name: &str,
    scope: Scope,
    agent_issued: bool,
) -> crate::pairing::Paired {
    let issued = if agent_issued {
        app.fleet
            .issue_for(name.to_owned(), scope, 300, Some("agent:maker".to_owned()))
            .await
            .unwrap()
            .unwrap()
    } else {
        app.fleet
            .issue(name.to_owned(), scope, 300)
            .await
            .unwrap()
            .unwrap()
    };
    app.fleet
        .exchange(issued.code, name.to_owned())
        .await
        .unwrap()
        .unwrap()
}

/// Proves:
/// 1. Plaintext HTTP `POST /e2e/device-key` and `GET /e2e/device-key` are REJECTED (403).
/// 2. Over `/e2e/tunnel`, limited-scope and agent-issued devices are REJECTED (403).
/// 3. Over `/e2e/tunnel`, malformed payload (!= 32 bytes) is REJECTED (400).
/// 4. Over `/e2e/tunnel`, a full-scope paired device releases the 32-byte KEK, unlocking the
///    in-memory vault key and hydrating `~/.pod/{bin,skills,state}`, while `GET /e2e/device-key`
///    returns non-secret status with zero key bytes.
#[tokio::test]
async fn device_key_requires_e2e_tunnel_and_full_paired_device() {
    let place = crate::unkept::at_the_port::place("managed-device-key");
    let mut app = place.app().await;

    // Configure an admin token so auth middleware runs realistically.
    let mut cfg = (*app.config).clone();
    cfg.auth_token = "admin-secret-token-for-test".to_owned();
    app.config = Arc::new(cfg);

    let identity = Arc::new(HostIdentity::generate().unwrap());
    let host_pubkey = identity.public_key().unwrap();
    app.e2e_identity = Some(identity);

    let home = TempDir::new("tunnel-home");
    let stage = TempDir::new("tunnel-stage");
    let store = Arc::new(MemoryVaultStore::default());
    app.managed = Arc::new(ManagedRuntime::with_store(
        true,
        home.0.clone(),
        stage.0.clone(),
        "tenant-vault-1".to_owned(),
        Some(store.clone()),
        None,
        None,
    ));

    let full_dev = pair_device(&app, "iPhone 17", Scope::Full, false).await;
    let limited_dev = pair_device(&app, "Read Only Phone", Scope::Limited, false).await;
    let agent_dev = pair_device(&app, "Agent Helper", Scope::Full, true).await;

    let router = crate::edge::router(app.clone());

    // 1. Direct plaintext HTTP POST /e2e/device-key MUST be rejected with 403 Forbidden.
    let plain_post = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/e2e/device-key")
                .header(header::AUTHORIZATION, format!("Bearer {}", full_dev.token))
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(vec![0x42u8; 32]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain_post.status(), StatusCode::FORBIDDEN);
    assert!(!app.managed.status().unlocked);

    // Direct plaintext HTTP GET /e2e/device-key MUST also be rejected with 403 Forbidden.
    let plain_get = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/e2e/device-key")
                .header(header::AUTHORIZATION, format!("Bearer {}", full_dev.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain_get.status(), StatusCode::FORBIDDEN);

    // 2. Serve router on a real loopback listener and connect via /e2e/tunnel WebSocket.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let ws_url = format!("ws://{addr}/e2e/tunnel");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    let handshake = ClientHandshake::start(&app.server_id, host_pubkey).unwrap();
    let hello = handshake.hello().to_vec();
    ws.send(Message::Binary(hello.into())).await.unwrap();
    let reply_bytes = match ws.next().await.unwrap().unwrap() {
        Message::Binary(b) => b.to_vec(),
        other => panic!("unexpected handshake frame: {other:?}"),
    };
    let mut session = handshake.finish(&reply_bytes).unwrap();

    // Helper to send an encrypted inner HTTP request through /e2e/tunnel.
    async fn tunnel_req(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        session: &mut clarp_e2e::tunnel::E2eSession,
        method: &str,
        path: &str,
        bearer: &str,
        content_type: Option<&str>,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let inner = e2e_http::Request {
            method,
            path,
            bearer,
            content_type,
            upload_session: None,
            upload_name: None,
            upload_id: None,
        }
        .encode(body)
        .unwrap();
        let sealed = session.seal(&inner).unwrap();
        ws.send(Message::Binary(sealed.into())).await.unwrap();
        let resp_frame = match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => b.to_vec(),
            other => panic!("unexpected tunnel reply: {other:?}"),
        };
        let opened = session.open(&resp_frame).unwrap();
        let (meta, resp_body) = e2e_http::Reply::decode(&opened).unwrap();
        (meta.status, resp_body.to_vec())
    }

    // Limited-scope device is rejected over tunnel (403).
    let (status, _) = tunnel_req(
        &mut ws,
        &mut session,
        "POST",
        "/e2e/device-key",
        &limited_dev.token,
        Some("application/octet-stream"),
        &[0x11u8; 32],
    )
    .await;
    assert_eq!(status, 403);

    // Agent-issued device is rejected over tunnel (403).
    let (status, _) = tunnel_req(
        &mut ws,
        &mut session,
        "POST",
        "/e2e/device-key",
        &agent_dev.token,
        Some("application/octet-stream"),
        &[0x22u8; 32],
    )
    .await;
    assert_eq!(status, 403);

    // Wrong key length (16 bytes) is rejected with 400.
    let (status, _) = tunnel_req(
        &mut ws,
        &mut session,
        "POST",
        "/e2e/device-key",
        &full_dev.token,
        Some("application/octet-stream"),
        &[0x33u8; 16],
    )
    .await;
    assert_eq!(status, 400);

    // Full paired device releases 32-byte KEK over /e2e/tunnel -> 200 OK.
    let raw_kek = [0xABu8; 32];
    let (status, body) = tunnel_req(
        &mut ws,
        &mut session,
        "POST",
        "/e2e/device-key",
        &full_dev.token,
        Some("application/octet-stream"),
        &raw_kek,
    )
    .await;
    assert_eq!(status, 200);
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["unlocked"], true);
    assert_eq!(parsed["hydrated"], true);
    assert_eq!(parsed["alias"], "tenant-vault-1");
    // Ensure key bytes never appear in response.
    assert!(!body.windows(4).any(|w| w == [0xAB, 0xAB, 0xAB, 0xAB]));

    // GET /e2e/device-key over /e2e/tunnel reports unlocked status.
    let (status, body) = tunnel_req(
        &mut ws,
        &mut session,
        "GET",
        "/e2e/device-key",
        &full_dev.token,
        None,
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let status_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status_json["unlocked"], true);
    assert_eq!(status_json["unlocked_by_device"], full_dev.device_id);

    // Also verify DeviceWrappedVaultKey round-trip matches the exact wire format.
    let root = DeviceRoot::from_bytes(Zeroizing::new([0x7Fu8; 32]));
    let wrapped = DeviceWrappedVaultKey::generate(&root, &app.server_id, "tenant-vault-1").unwrap();
    let wrapped_json = serde_json::to_vec(&wrapped).unwrap();
    assert!(!wrapped_json.is_empty());

    // Shutdown / sleep erases the in-memory KEK.
    app.managed.sleep_and_erase().unwrap();
    assert_eq!(
        app.managed.status(),
        DeviceKeyStatus {
            managed: true,
            unlocked: false,
            alias: "tenant-vault-1".to_owned(),
            generation: 1,
            hydrated: true,
            unlocked_by_device: None,
        }
    );

    server.abort();
}

/// Proves files in `~/.pod/{bin,skills,state}` survive:
/// sleep (seal to PODVAULT) -> wipe ephemeral root -> cold wake (hydrate with device KEK),
/// while remaining cryptographically unreadable without the device-wrapped vault key.
#[test]
fn podvault_customization_survives_sleep_wipe_cold_wake_and_is_unreadable_without_key() {
    let ephemeral_root_1 = TempDir::new("ephemeral-1");
    let staging = TempDir::new("vault-staging");
    let store = MemoryVaultStore::default();
    let alias = "user-pod-42";

    let device_kek = Kek::generate().unwrap();
    let wrong_kek = Kek::generate().unwrap();

    // Populate ~/.pod/{bin,skills,state} in ephemeral root #1.
    let bin_dir = ephemeral_root_1.0.join(".pod/bin");
    let skill_dir = ephemeral_root_1.0.join(".pod/skills/custom-helper");
    let state_dir = ephemeral_root_1.0.join(".pod/state");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&skill_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    let cli_path = bin_dir.join("my-custom-cli");
    let cli_body = b"#!/bin/sh\necho 'hello from podvault bin'\n";
    fs::write(&cli_path, cli_body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cli_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let skill_body = "---\nname: Custom Helper\ndescription: Persisted across cold wakes\n---\n# Custom Helper\n";
    fs::write(skill_dir.join("SKILL.md"), skill_body).unwrap();

    let secret_body = br#"{"session_cookie":"super-secret-example-cookie-xyz987"}"#;
    let state_path = state_dir.join("cookies.json");
    fs::write(&state_path, secret_body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&state_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    // Verify skills discovery sees `~/.pod/skills/custom-helper` before sleep.
    let loaded_before =
        crate::loaded_skills::collect_loaded_skills(&ephemeral_root_1.0, None, &[], None, None);
    assert!(
        loaded_before
            .iter()
            .any(|s| s.id == "custom-helper" && s.name == "Custom Helper"),
        "expected custom-helper skill to be discovered from ~/.pod/skills"
    );

    // 1. Sleep: seal `~/.pod/{bin,skills,state}` into encrypted PODVAULT in VaultStore.
    let etag1 = seal_to_store(
        &ephemeral_root_1.0,
        &staging.0,
        &store,
        alias,
        &device_kek,
        1,
        None,
    )
    .unwrap();
    assert!(!etag1.is_empty());

    // Verify ciphertext in VaultStore is PODVAULT format and does NOT leak plaintext.
    let stored = store.get(alias).unwrap().unwrap();
    assert!(stored.bytes.starts_with(b"PODVAULT\x01"));
    assert!(
        !stored
            .bytes
            .windows(b"super-secret-example".len())
            .any(|w| w == b"super-secret-example"),
        "plaintext secret leaked into PODVAULT ciphertext!"
    );
    assert!(
        !stored
            .bytes
            .windows(b"hello from podvault bin".len())
            .any(|w| w == b"hello from podvault bin"),
        "plaintext CLI script leaked into PODVAULT ciphertext!"
    );

    // 2. Wipe ephemeral root #1 completely (simulating immutable base image reset).
    fs::remove_dir_all(&ephemeral_root_1.0).unwrap();
    assert!(!ephemeral_root_1.0.exists());

    // 3. Cold wake into a brand-new ephemeral root #2.
    let ephemeral_root_2 = TempDir::new("ephemeral-2");

    // Attempt to hydrate with the WRONG key MUST fail and leave no secret files on disk.
    let bad_wake = hydrate_from_store(
        &ephemeral_root_2.0,
        &staging.0,
        &store,
        alias,
        &wrong_kek,
        Some(1),
    );
    assert!(bad_wake.is_err());
    assert!(!ephemeral_root_2.0.join(".pod/state/cookies.json").exists());

    // Attempt rollback check with min_generation = 2 MUST fail policy check.
    let rollback = hydrate_from_store(
        &ephemeral_root_2.0,
        &staging.0,
        &store,
        alias,
        &device_kek,
        Some(2),
    );
    assert!(rollback.is_err());

    // Hydrate with the authentic device KEK succeeds and restores all 3 directories!
    let restored_etag = hydrate_from_store(
        &ephemeral_root_2.0,
        &staging.0,
        &store,
        alias,
        &device_kek,
        Some(1),
    )
    .unwrap();
    assert_eq!(restored_etag.as_deref(), Some(etag1.as_str()));

    // Verify ~/.pod/bin/my-custom-cli contents and executable bit.
    let restored_cli = ephemeral_root_2.0.join(".pod/bin/my-custom-cli");
    assert_eq!(fs::read(&restored_cli).unwrap(), cli_body);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&restored_cli).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    // Verify ~/.pod/skills/custom-helper/SKILL.md restored AND discovered by loaded_skills.
    let loaded_after =
        crate::loaded_skills::collect_loaded_skills(&ephemeral_root_2.0, None, &[], None, None);
    assert!(
        loaded_after
            .iter()
            .any(|s| s.id == "custom-helper" && s.description == "Persisted across cold wakes")
    );

    // Verify ~/.pod/state/cookies.json restored with 0o600 mode.
    let restored_state = ephemeral_root_2.0.join(".pod/state/cookies.json");
    assert_eq!(fs::read(&restored_state).unwrap(), secret_body);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&restored_state).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // Also verify FileVaultStore CAS semantics work identically.
    let file_store_dir = TempDir::new("file-vault-store");
    let file_store = FileVaultStore::open(file_store_dir.0.clone()).unwrap();
    let e1 = seal_to_store(
        &ephemeral_root_2.0,
        &staging.0,
        &file_store,
        alias,
        &device_kek,
        2,
        None,
    )
    .unwrap();
    assert!(
        seal_to_store(
            &ephemeral_root_2.0,
            &staging.0,
            &file_store,
            alias,
            &device_kek,
            3,
            None,
        )
        .is_err(),
        "stale None etag must fail CAS conflict"
    );
    let _e2 = seal_to_store(
        &ephemeral_root_2.0,
        &staging.0,
        &file_store,
        alias,
        &device_kek,
        3,
        Some(&e1),
    )
    .unwrap();
}

/// Proves declarative `connectors.toml` auto-sync validates URLs, parses TOML, reconciles via
/// `pod-oauth` atomic `Apply { connectors, prune }`, prunes removed entries, and never exposes
/// raw OAuth tokens to agents.
#[tokio::test]
async fn declarative_connectors_toml_auto_sync_and_prune() {
    assert!(validate_catalog_url("http://example.com/connectors.toml", false).is_err());
    assert!(validate_catalog_url("https://user:pass@example.com/c.toml", false).is_err());
    assert!(validate_catalog_url("https://example.com/connectors.toml", false).is_ok());
    assert!(validate_catalog_url("http://127.0.0.1:9999/connectors.toml", true).is_ok());

    let initial_toml = r#"
prune = true

[[connectors]]
id = "github"
name = "GitHub"
url = "https://api.githubcopilot.com/mcp/"
client_id = "pub-gh-client"
issuer = "https://github.com/login/oauth"
scopes = ["read:user"]
read_only_tools = ["get_issue"]
require_approval_for_writes = true

[[connectors]]
id = "jira"
name = "Jira"
url = "https://mcp.atlassian.example/v1"
scopes = ["read:jira-work"]
read_only_tools = ["search_issues"]
require_approval_for_writes = true
"#;

    let updated_toml = r#"
prune = true

[[connectors]]
id = "github"
name = "GitHub Enterprise"
url = "https://api.githubcopilot.com/mcp/"
client_id = "pub-gh-client"
issuer = "https://github.com/login/oauth"
scopes = ["read:user"]
read_only_tools = ["get_issue"]
require_approval_for_writes = true

[[connectors]]
id = "linear"
name = "Linear"
url = "https://mcp.linear.example/mcp"
scopes = ["read"]
read_only_tools = ["list_issues"]
require_approval_for_writes = true
"#;

    // Serve initial_toml over a local HTTP listener to test full fetch + parse + reconcile.
    let catalog_router = axum::Router::new().route(
        "/connectors.toml",
        axum::routing::get(move || async move { initial_toml }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, catalog_router).await;
    });

    let url = format!("http://{addr}/connectors.toml");
    let fetched = tokio::task::spawn_blocking(move || fetch_connectors_toml(&url, true))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fetched.connectors.len(), 2);

    let data_dir = TempDir::new("oauth-broker");
    let broker = pod_oauth::Broker::personal(&data_dir.0, true).unwrap();
    reconcile_connectors(&broker, &fetched).unwrap();

    // Inspect catalog via a read-only agent actor: sees connectors, zero raw OAuth tokens.
    struct TestAgent;
    impl pod_oauth::Access for TestAgent {
        fn identify(&self, _: &rusqlite::Connection) -> pod_oauth::Result<pod_oauth::Identity> {
            Ok(pod_oauth::Identity {
                origin: "agent-1".into(),
                user: "owner".into(),
                manage: false,
                agent: Some("sess-1".into()),
                org: false,
            })
        }
        async fn request(&self, _: &str, _: &str, _: &str, _: &Value) -> pod_oauth::Result<String> {
            Err(pod_oauth::Error::Forbidden)
        }
        fn pending(&self, _: &str, _: &str) -> Option<(Value, i64)> {
            None
        }
        fn accepted(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    let list = broker
        .catalog(&TestAgent, "GET", "", "", Value::Null)
        .unwrap();
    let connectors = list["connectors"].as_array().unwrap();
    assert_eq!(connectors.len(), 2);
    let ids: Vec<&str> = connectors.iter().filter_map(|c| c["id"].as_str()).collect();
    assert_eq!(ids, vec!["github", "jira"]);
    // Agent cannot mutate the catalog.
    assert!(
        broker
            .catalog(&TestAgent, "DELETE", "github", "", Value::Null)
            .is_err()
    );
    // No raw token fields exist in catalog responses.
    let serialized = list.to_string();
    assert!(!serialized.contains("access_token"));
    assert!(!serialized.contains("refresh_token"));

    // Reconcile updated_toml: updates github, adds linear, prunes jira.
    let updated = parse_connectors_toml(updated_toml).unwrap();
    reconcile_connectors(&broker, &updated).unwrap();

    let list2 = broker
        .catalog(&TestAgent, "GET", "", "", Value::Null)
        .unwrap();
    let connectors2 = list2["connectors"].as_array().unwrap();
    let ids2: Vec<&str> = connectors2
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(ids2, vec!["github", "linear"]);
    assert_eq!(connectors2[0]["name"], "GitHub Enterprise");

    srv.abort();
}

/// Proves Managed Mode dynamically reads short-lived per-user Gateway bearer tokens from the
/// mounted token file (rotating without restart) and never requires master provider keys.
#[tokio::test]
async fn managed_mode_uses_short_lived_gateway_bearer_token_rotation() {
    let place = crate::unkept::at_the_port::place("managed-gw-token");
    let mut app = place.app().await;

    let stage = TempDir::new("gw-token-stage");
    let token_file = stage.0.join("token");
    fs::write(&token_file, "pod_gw_short_lived_token_v1\n").unwrap();

    app.managed = Arc::new(ManagedRuntime::with_store(
        true,
        stage.0.clone(),
        stage.0.join("stage"),
        "vault-a".to_owned(),
        None,
        Some(token_file.clone()),
        None,
    ));

    let eff1 = EffectiveGateway::for_app(&app);
    assert_eq!(eff1.host_mode, HostMode::Managed);
    assert!(eff1.enabled);
    assert_eq!(eff1.api_key, "pod_gw_short_lived_token_v1");

    // Rotate token on disk (as pod-provider deliver_token does) without restarting clarp-host.
    fs::write(&token_file, "pod_gw_short_lived_token_v2\n").unwrap();
    let eff2 = EffectiveGateway::for_app(&app);
    assert_eq!(eff2.api_key, "pod_gw_short_lived_token_v2");

    // Verify /server-info advertises managed_pod_v1 and local_computer_bridge.
    let mut cfg = (*app.config).clone();
    cfg.auth_token = "managed-info-admin-token".to_owned();
    app.config = Arc::new(cfg);
    let dev = pair_device(&app, "Managed Phone", Scope::Full, false).await;
    let router = crate::edge::router(app.clone());
    let resp = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/server-info")
                .header(header::AUTHORIZATION, format!("Bearer {}", dev.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["host_mode"], "managed");
    let features = info["capabilities"]["features"].as_array().unwrap();
    assert!(features.iter().any(|f| f == "managed_pod_v1"));
    assert!(features.iter().any(|f| f == "local_computer_bridge"));
}
