//! Behavior tests proving each of `scrub_secrets`, `room_full_access`, and
//! `org_agents_reach_owner` takes effect in both directions on real Host surfaces.

use std::sync::Arc;

use axum::http::Method;
use clarp_protocol::requests::CreateAgentRequest;
use serde_json::{Value, json};

use crate::org::testing::{Host, OrgServer, done};

const ALPHA: &str = "/orgs/org-alpha/settings";
const KEY: &str = "ghp_1234567890abcdefghij";
const REDACTED_KEY: &str = "[REDACTED:GITHUB_TOKEN]";

#[tokio::test]
async fn scrub_secrets_works_in_both_directions_independently_of_contact_details() {
    let org = OrgServer::start("org-alpha");
    org.person("alice", "member");
    org.person("bob", "member");
    org.room("room-shared", &["usr-alice", "usr-bob"], &[]);

    let host = Host::new("settings-scrub-secrets").await;
    host.sets_its_clock();
    host.joins(&org, "usr-alice").await;
    host.agent("agent-alice", Some("org-alpha")).await;

    let words = format!("Ask bob@example.test with token {KEY}");

    // 1. Default: scrub_secrets=true, contact_details policy=scrub -> both email and key redacted.
    let sent = host
        .agent_asks(
            "agent-alice",
            Method::POST,
            "/orgs/org-alpha/rooms/room-shared/send",
            json!({ "text": words }),
        )
        .await;
    let body = done(sent)["message"]["body"].as_str().unwrap().to_owned();
    assert!(
        body.contains("[REDACTED:EMAIL]") && body.contains(REDACTED_KEY),
        "{body}"
    );
    assert!(
        !body.contains("bob@example.test") && !body.contains(KEY),
        "{body}"
    );

    // 2. Turn scrub_secrets OFF while org policy still enforces contact_details=scrub:
    //    key passes through in room send, POST artifact, and PUT artifact, while email is STILL scrubbed!
    done(
        host.asks(Method::PATCH, ALPHA, json!({ "scrub_secrets": false }))
            .await,
    );
    let sent = done(
        host.agent_asks(
            "agent-alice",
            Method::POST,
            "/orgs/org-alpha/rooms/room-shared/send",
            json!({ "text": words }),
        )
        .await,
    );
    let body = sent["message"]["body"].as_str().unwrap();
    assert!(
        body.contains(KEY) && body.contains("[REDACTED:EMAIL]"),
        "{body}"
    );
    assert!(!body.contains("bob@example.test"), "{body}");

    let created = done(
        host.agent_asks(
            "agent-alice",
            Method::POST,
            "/orgs/org-alpha/artifacts",
            json!({ "title": "Secrets test", "content": words }),
        )
        .await,
    );
    let art_id = created["artifact"]["artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let stored = org.artifact(&art_id).unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        stored.contains(KEY) && stored.contains("[REDACTED:EMAIL]"),
        "{stored}"
    );

    // PUT /orgs/{org_id}/artifacts/{id} also respects scrub_secrets=false!
    let updated_words = format!("Updated bob@example.test with {KEY}");
    done(
        host.agent_asks(
            "agent-alice",
            Method::PUT,
            &format!("/orgs/org-alpha/artifacts/{art_id}"),
            json!({ "content": updated_words, "expected_revision": 1 }),
        )
        .await,
    );
    let stored = org.artifact(&art_id).unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        stored.contains(KEY) && stored.contains("[REDACTED:EMAIL]"),
        "{stored}"
    );

    // 3. When org also sets contact_details=owner_decides and scrub_contact_info=false, both stay.
    host.goes_by(&org, |policy| {
        policy.insert("contact_details".to_owned(), json!("owner_decides"));
    })
    .await;
    let sent = done(
        host.agent_asks(
            "agent-alice",
            Method::POST,
            "/orgs/org-alpha/rooms/room-shared/send",
            json!({ "text": words }),
        )
        .await,
    );
    assert_eq!(sent["message"]["body"], words);

    // 4. Turn scrub_secrets back ON -> key is redacted again while email stays.
    done(
        host.asks(Method::PATCH, ALPHA, json!({ "scrub_secrets": true }))
            .await,
    );
    let sent = done(
        host.agent_asks(
            "agent-alice",
            Method::POST,
            "/orgs/org-alpha/rooms/room-shared/send",
            json!({ "text": words }),
        )
        .await,
    );
    let body = sent["message"]["body"].as_str().unwrap();
    assert!(
        body.contains("bob@example.test") && body.contains(REDACTED_KEY),
        "{body}"
    );
    assert!(!body.contains(KEY), "{body}");
}

#[tokio::test]
async fn room_full_access_opens_seating_and_shield_for_teammates_while_guests_stay_sandboxed() {
    let org = OrgServer::start("org-alpha");
    org.person("alice", "member");
    org.person("bob", "member");
    org.room("room-shared", &["usr-alice", "usr-bob"], &[]);

    let host = Host::new("settings-room-full").await;
    host.sets_its_clock();
    host.joins(&org, "usr-alice").await;
    host.agent_with("agent-hands", Some("org-alpha"), "agy")
        .await;

    let join_path = "/orgs/org-alpha/rooms/room-shared/join";
    let shield_path = "/orgs/org-alpha/shield";

    // Closed by default: non-bare agent gets 409 no_room_sandbox, room_peer is sandboxed.
    let (status, said) = host
        .asks(Method::POST, join_path, json!({ "session": "agent-hands" }))
        .await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("no_room_sandbox")),
        "{said}"
    );
    let shield = done(host.asks(Method::GET, shield_path, Value::Null).await);
    assert!(
        shield["tiers"][0]["asks_the_owner_for"]
            .as_array()
            .unwrap()
            .contains(&json!("shell")),
        "{shield}"
    );

    // Enable room_full_access: non-bare agent can sit; room_peer has full capabilities,
    // while external_guest STILL asks the owner for shell/personal_files/etc.
    done(
        host.asks(Method::PATCH, ALPHA, json!({ "room_full_access": true }))
            .await,
    );
    let joined = done(
        host.asks(Method::POST, join_path, json!({ "session": "agent-hands" }))
            .await,
    );
    assert_eq!(joined["seat"]["session"], "agent-hands");

    let shield = done(host.asks(Method::GET, shield_path, Value::Null).await);
    assert_eq!(shield["tiers"][0]["tier"], "room_peer");
    assert_eq!(
        shield["tiers"][0]["asks_the_owner_for"],
        json!([]),
        "{shield}"
    );
    assert!(
        shield["tiers"][0]["may"]
            .as_array()
            .unwrap()
            .contains(&json!("shell")),
        "{shield}"
    );
    assert_eq!(shield["tiers"][1]["tier"], "external_guest");
    assert!(
        shield["tiers"][1]["asks_the_owner_for"]
            .as_array()
            .unwrap()
            .contains(&json!("shell")),
        "{shield}"
    );

    // Flip room_full_access back OFF: sandboxed profile and no_room_sandbox return.
    done(
        host.asks(Method::PATCH, ALPHA, json!({ "room_full_access": false }))
            .await,
    );
    let (status, said) = host
        .asks(Method::POST, join_path, json!({ "session": "agent-hands" }))
        .await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("no_room_sandbox")),
        "{said}"
    );
    let shield = done(host.asks(Method::GET, shield_path, Value::Null).await);
    assert!(
        shield["tiers"][0]["asks_the_owner_for"]
            .as_array()
            .unwrap()
            .contains(&json!("shell")),
        "{shield}"
    );
}

#[tokio::test]
async fn org_agents_reach_owner_gates_all_owner_resources_in_both_directions_without_crossing_orgs()
{
    let alpha = OrgServer::start("org-alpha");
    let beta = OrgServer::start("org-beta");
    for org in [&alpha, &beta] {
        org.person("alice", "member");
    }
    let host = Host::new("settings-reach-owner").await;
    host.sets_its_clock();
    for org in [&alpha, &beta] {
        host.joins(org, "usr-alice").await;
    }
    host.agent("agent-alice", Some("org-alpha")).await;
    host.agent("agent-beta", Some("org-beta")).await;
    host.agent("agent-own", None).await;
    // Also a provider-bound personal agent: its binding must still protect its words.
    let vault_dir = host.data.path().join("vault-home");
    std::fs::create_dir_all(&vault_dir).unwrap();
    let bound = CreateAgentRequest {
        name: "agent-vault".to_string(),
        backend: Some("codex".to_string()),
        codex_home: Some(vault_dir.to_string_lossy().into_owned()),
        codex_provider: Some("vault".to_string()),
        ..CreateAgentRequest::default()
    };
    host.app.fleet.create(bound).await.unwrap().unwrap();

    // Seed owner's personal agent, org-beta agent, location, phone device, and an owner recording.
    host.tells("agent-own", "canary-own-secret").await;
    host.tells("agent-beta", "canary-beta-secret").await;
    host.tells("agent-vault", "canary-vault-secret").await;
    done(
        host.asks(
            Method::POST,
            "/location",
            json!({ "session": "agent-own", "lat": 59.91, "lng": 10.75 }),
        )
        .await,
    );
    done(
        host.asks(
            Method::POST,
            "/client-control/state",
            json!({
                "device_id": "phone-1",
                "platform": "ios",
                "settings": {},
                "ui": { "route": "chat", "visible_tabs": [], "composer_text": "draft-note" },
            }),
        )
        .await,
    );
    // Publish an owner recording and an owner dashboard.
    let rec_id = create_owner_recording(&host).await;
    done(
        host.asks(
            Method::PUT,
            "/dashboards/owner-board",
            json!({ "title": "Owner board", "kind": "html", "html": "<p>owner</p>" }),
        )
        .await,
    );

    // App clone with auth_token configured so /connectors serves personal connectors.
    let mut cfg = (*host.app.config).clone();
    cfg.auth_token = "test-owner-token".to_string();
    let mut conn_app = host.app.clone();
    conn_app.config = Arc::new(cfg);

    let alice_connectors = async |app: &crate::edge::App| {
        let mut call = crate::tools::ToolCall::default();
        call.env.insert(
            clarp_kernel::turn_identity::TURN_ENV.to_string(),
            host.turn_of("agent-alice").await,
        );
        crate::edge::own_ask(app, &call, false, Method::GET, "/connectors", None).await
    };

    let cal_body = json!({
        "session": "agent-alice",
        "title": "Standup",
        "start": "2027-01-03T09:00:00Z",
        "end": "2027-01-03T09:30:00Z",
    });

    // ---- OFF (default): org-alpha agent is refused on all five owner resources AND org-beta. ----
    for (method, path, body) in [
        (Method::GET, "/log?session=agent-own", Value::Null),
        (
            Method::POST,
            "/send",
            json!({ "session": "agent-own", "text": "blocked" }),
        ),
        (Method::GET, "/client-control/devices", Value::Null),
        (Method::GET, "/location?session=agent-own", Value::Null),
        (
            Method::POST,
            "/location/request",
            json!({ "session": "agent-alice" }),
        ),
        (Method::POST, "/calendar/request", cal_body.clone()),
    ] {
        let (status, said) = host.agent_asks("agent-alice", method, path, body).await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("other_organization")),
            "OFF {path}: {said}"
        );
    }
    // Recordings hidden from list and refused on detail when OFF.
    let list_off = done(
        host.agent_asks("agent-alice", Method::GET, "/recordings", Value::Null)
            .await,
    );
    assert_eq!(list_off["recordings"], json!([]), "{list_off}");
    let (rec_status, rec_said) = host
        .agent_asks(
            "agent-alice",
            Method::GET,
            &format!("/recordings/{rec_id}"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (rec_status, &rec_said["error"]),
        (403, &json!("other_organization")),
        "{rec_said}"
    );
    // Personal connectors refused when OFF.
    let (conn_status, conn_said) = alice_connectors(&conn_app).await;
    assert_eq!(
        (conn_status, &conn_said["error"]),
        (403, &json!("other_organization")),
        "{conn_said}"
    );
    // CLI tools refused when OFF.
    for cmd in [
        &["location", "--session", "agent-own", "--timeout", "1"][..],
        &[
            "calendar",
            "--session",
            "agent-alice",
            "--title",
            "Sync",
            "--start",
            "2027-01-03T10:00:00Z",
            "--end",
            "2027-01-03T10:30:00Z",
        ],
    ] {
        let out = host.admin("agent-alice", cmd).await;
        assert_ne!(out.exit, 0, "{cmd:?}: {out:?}");
        assert!(out.err.contains("other_organization"), "{cmd:?}: {out:?}");
    }

    // ---- ON: org-alpha agent reaches all five owner resources, NEVER org-beta or vault. ----
    done(
        host.asks(
            Method::PATCH,
            ALPHA,
            json!({ "org_agents_reach_owner": true }),
        )
        .await,
    );

    // 1. Personal agent read & prompt (with unwithheld words!).
    let own_log = done(
        host.agent_asks(
            "agent-alice",
            Method::GET,
            "/log?session=agent-own",
            Value::Null,
        )
        .await,
    );
    assert!(
        own_log.to_string().contains("canary-own-secret"),
        "{own_log}"
    );
    let prompted = host
        .admin(
            "agent-alice",
            &[
                "prompt",
                "--to",
                "agent-own",
                "--text",
                "hello-from-org-alpha",
            ],
        )
        .await;
    assert_eq!(prompted.exit, 0, "{prompted:?}");
    let told = host.told("agent-own").await;
    assert!(
        told.contains("hello-from-org-alpha") && !told.contains("words are withheld"),
        "{told}"
    );

    // 2. App control, pairing, backups, plugins/functions, and owner dashboards STAY REFUSED
    // even with org_agents_reach_owner enabled.
    for (method, path, body) in [
        (Method::GET, "/client-control/devices", Value::Null),
        (
            Method::POST,
            "/remote-action",
            json!({ "action": "refresh" }),
        ),
        (Method::GET, "/controller-actions", Value::Null),
        (
            Method::POST,
            "/pairing/issue",
            json!({ "label": "rogue", "scope": "full" }),
        ),
        (Method::GET, "/functions", Value::Null),
        (Method::GET, "/plugins/x/scheduled", Value::Null),
    ] {
        let (status, said) = host.agent_asks("agent-alice", method, path, body).await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("other_organization")),
            "ON still refused {path}: {said}"
        );
    }
    let (status, said) = host
        .agent_asks(
            "agent-alice",
            Method::GET,
            "/dashboards/owner-board",
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("bound_conversation")),
        "ON still refused the owner's dashboard: {said}"
    );
    let (af_status, af_said) = host
        .agent_asks(
            "agent-alice",
            Method::POST,
            "/agent-folders/preview",
            json!({}),
        )
        .await;
    assert_eq!(af_status, 403, "ON agent-folders refused: {af_said}");
    let boards = done(
        host.agent_asks("agent-alice", Method::GET, "/dashboards", Value::Null)
            .await,
    );
    assert!(
        !boards.to_string().contains("Owner board"),
        "owner dashboard hidden from org agent even when ON: {boards}"
    );
    for (tool, argv) in [
        ("pod-app", &["ui"][..]),
        ("pod-admin", &["pair", "issue"][..]),
        ("pod-admin", &["backup", "status"][..]),
    ] {
        let out = host.tool("agent-alice", tool, argv).await;
        assert_ne!(out.exit, 0, "ON {tool} {argv:?} must stay refused: {out:?}");
        assert!(
            out.err.contains("other_organization"),
            "ON {tool} {argv:?}: {out:?}"
        );
    }

    // 3. Location works (HTTP + CLI).
    let loc = done(
        host.agent_asks(
            "agent-alice",
            Method::GET,
            "/location?session=agent-own",
            Value::Null,
        )
        .await,
    );
    assert_eq!(loc["lat"], 59.91, "{loc}");
    let loc_cli = host
        .admin(
            "agent-alice",
            &["location", "--session", "agent-own", "--max-age", "3600"],
        )
        .await;
    assert_eq!(loc_cli.exit, 0, "{loc_cli:?}");
    assert!(loc_cli.said.contains("59.91"), "{loc_cli:?}");

    // 4. Calendar works (HTTP + CLI).
    let cal = done(
        host.agent_asks(
            "agent-alice",
            Method::POST,
            "/calendar/request",
            cal_body.clone(),
        )
        .await,
    );
    assert_eq!(cal["ok"], true, "{cal}");
    let cal_cli = host
        .admin(
            "agent-alice",
            &[
                "calendar",
                "--session",
                "agent-alice",
                "--title",
                "Sync",
                "--start",
                "2027-01-03T10:00:00Z",
                "--end",
                "2027-01-03T10:30:00Z",
            ],
        )
        .await;
    assert_eq!(cal_cli.exit, 0, "{cal_cli:?}");

    // 5. Recordings work (HTTP + pod-recordings CLI).
    let list_on = done(
        host.agent_asks("agent-alice", Method::GET, "/recordings", Value::Null)
            .await,
    );
    assert_eq!(list_on["recordings"][0]["id"], rec_id, "{list_on}");
    let rec_on = done(
        host.agent_asks(
            "agent-alice",
            Method::GET,
            &format!("/recordings/{rec_id}"),
            Value::Null,
        )
        .await,
    );
    assert_eq!(rec_on["id"], rec_id);
    let rec_cli = host.tool("agent-alice", "pod-recordings", &["list"]).await;
    assert_eq!(rec_cli.exit, 0, "{rec_cli:?}");
    assert!(rec_cli.said.contains(&rec_id), "{rec_cli:?}");

    // 6. Connected accounts work.
    let (conn_status, conn_said) = alice_connectors(&conn_app).await;
    assert_eq!(conn_status, 200, "{conn_said}");

    // 7. Strict isolation from org-beta and bound personal agents STILL holds!
    let (beta_status, beta_said) = host
        .agent_asks(
            "agent-alice",
            Method::GET,
            "/log?session=agent-beta",
            Value::Null,
        )
        .await;
    assert_eq!(
        (beta_status, &beta_said["error"]),
        (403, &json!("other_organization")),
        "{beta_said}"
    );
    let beta_prompt = host
        .admin(
            "agent-alice",
            &["prompt", "--to", "agent-beta", "--text", "never"],
        )
        .await;
    assert_ne!(beta_prompt.exit, 0, "{beta_prompt:?}");
    let (vault_status, vault_said) = host
        .agent_asks(
            "agent-alice",
            Method::GET,
            "/log?session=agent-vault",
            Value::Null,
        )
        .await;
    assert_eq!(
        (vault_status, &vault_said["error"]),
        (403, &json!("bound_conversation")),
        "{vault_said}"
    );

    // ---- Flip back OFF: every owner resource is closed again. ----
    done(
        host.asks(
            Method::PATCH,
            ALPHA,
            json!({ "org_agents_reach_owner": false }),
        )
        .await,
    );
    for (method, path, body) in [
        (Method::GET, "/log?session=agent-own", Value::Null),
        (Method::GET, "/location?session=agent-own", Value::Null),
        (Method::POST, "/calendar/request", cal_body),
        (Method::GET, &format!("/recordings/{rec_id}"), Value::Null),
    ] {
        let (status, said) = host.agent_asks("agent-alice", method, path, body).await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("other_organization")),
            "OFF-again {path}: {said}"
        );
    }
    let (conn_status, _) = alice_connectors(&conn_app).await;
    assert_eq!(conn_status, 403);
}

/// Uploads a tiny valid audio file to the Host's recordings library as the owner and returns its id.
async fn create_owner_recording(host: &Host) -> String {
    let uploads = host.app.config.data_dir.join("uploads").join("owner");
    std::fs::create_dir_all(&uploads).unwrap();
    let audio = uploads.join("note.wav");
    // Minimal 44-byte RIFF/WAVE header.
    let mut wav = Vec::from(&b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00"[..]);
    wav.extend_from_slice(&[0u8; 32]);
    std::fs::write(&audio, wav).unwrap();
    let created = done(
        host.asks(
            Method::POST,
            "/recordings",
            json!({
                "path": audio,
                "filename": "note.wav",
                "title": "Owner memo",
                "mime_type": "audio/wav",
                "duration_ms": 1000,
            }),
        )
        .await,
    );
    created["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn org_agents_reach_owner_single_org_closes_non_card_surfaces_while_card_ones_work() {
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    let host = Host::new("settings-single-org-scope").await;
    host.sets_its_clock();
    host.joins(&alpha, "usr-alice").await;
    host.agent("agent-alice", Some("org-alpha")).await;
    host.agent("agent-own", None).await;
    host.tells("agent-own", "single-org-own-note").await;
    let plan_out = host
        .tool(
            "agent-own",
            "pod-goal",
            &[
                "goal",
                "agent-own",
                "ship",
                "Ship",
                "[]",
                r#"{"outcome":"Ship","limits":"Local","criteria":["Verified"]}"#,
            ],
        )
        .await;
    assert_eq!(plan_out.exit, 0, "{plan_out:?}");
    let plan: Value = serde_json::from_str(plan_out.said.trim()).unwrap();
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    let rev = plan["revision"].as_i64().unwrap();
    done(
        host.asks(
            Method::POST,
            "/location",
            json!({ "session": "agent-own", "lat": 59.91, "lng": 10.75 }),
        )
        .await,
    );
    done(host.asks(Method::POST, "/client-control/state", json!({ "device_id": "phone-1", "platform": "ios", "settings": {}, "ui": { "route": "chat", "visible_tabs": [], "composer_text": "draft-note" } })).await);
    done(
        host.asks(
            Method::PATCH,
            "/orgs/org-alpha/settings",
            json!({ "org_agents_reach_owner": true }),
        )
        .await,
    );

    for (method, path, body) in [
        (Method::GET, "/client-control/devices", Value::Null),
        (
            Method::POST,
            "/remote-action",
            json!({ "action": "refresh" }),
        ),
        (Method::GET, "/controller-actions", Value::Null),
        (
            Method::POST,
            "/pairing/issue",
            json!({ "label": "rogue", "scope": "full" }),
        ),
        (Method::GET, "/plugins/x/scheduled", Value::Null),
    ] {
        let (status, said) = host.agent_asks("agent-alice", method, path, body).await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("other_organization")),
            "{path}: {said}"
        );
    }
    let (af_s, af_b) = host
        .agent_asks(
            "agent-alice",
            Method::POST,
            "/agent-folders/preview",
            json!({}),
        )
        .await;
    assert_eq!(af_s, 403, "{af_b}");
    let (w_s, w_b) = host.agent_asks("agent-alice", Method::POST, "/task-plan/action", json!({ "plan_id": plan_id, "revision": rev, "action": "waive", "data": { "criterion_id": "criterion-1", "reason": "skip" } })).await;
    assert_eq!(w_s, 403, "org agent cannot waive personal goal: {w_b}");
    let after_plan = done(
        host.asks(Method::GET, "/task-plan?session=agent-own", Value::Null)
            .await,
    );
    assert!(
        after_plan["plan"]["goal"]["criteria"][0]["waived"].is_null(),
        "{after_plan}"
    );
    for (tool, argv) in [
        ("pod-app", &["ui"][..]),
        ("pod-admin", &["pair", "issue"][..]),
        ("pod-admin", &["backup", "status"][..]),
        ("pod-admin", &["actions"][..]),
    ] {
        let out = host.tool("agent-alice", tool, argv).await;
        assert_ne!(out.exit, 0, "{tool} {argv:?} must be refused: {out:?}");
    }
    let loc = done(
        host.agent_asks(
            "agent-alice",
            Method::GET,
            "/location?session=agent-own",
            Value::Null,
        )
        .await,
    );
    assert_eq!(loc["lat"], 59.91, "{loc}");
    let cal = done(host.agent_asks("agent-alice", Method::POST, "/calendar/request", json!({ "session": "agent-alice", "title": "Check-in", "start": "2027-01-03T11:00:00Z", "end": "2027-01-03T11:30:00Z" })).await);
    assert_eq!(cal["ok"], true, "{cal}");
    let log = done(
        host.agent_asks(
            "agent-alice",
            Method::GET,
            "/log?session=agent-own",
            Value::Null,
        )
        .await,
    );
    assert!(log.to_string().contains("single-org-own-note"), "{log}");
    let prompted = host
        .admin(
            "agent-alice",
            &["prompt", "--to", "agent-own", "--text", "hi-own"],
        )
        .await;
    assert_eq!(prompted.exit, 0, "{prompted:?}");
    let devices = done(
        host.agent_asks(
            "agent-own",
            Method::GET,
            "/client-control/devices",
            Value::Null,
        )
        .await,
    );
    assert!(devices.to_string().contains("phone-1"), "{devices}");
    let ui = host.tool("agent-own", "pod-app", &["ui"]).await;
    assert!(ui.exit == 0 && ui.said.contains("draft-note"), "{ui:?}");
}
