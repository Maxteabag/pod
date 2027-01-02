//! Caller read-scope filtering for `GET /hotseat/desk`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, header};
use clarp_kernel::conversation::Message;
use clarp_kernel::desk::Answers;
use clarp_kernel::turn::Admission;
use clarp_kernel::turn_identity::{KEY_BYTES, Standing, make};
use clarp_protocol::requests::CreateAgentRequest;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;
use crate::fleet::{AgentRecord, Amend};
use crate::pairing::Scope;

const OWNER_TOKEN: &str = "desk-scope-owner-token";
const KEY: [u8; KEY_BYTES] = [9; KEY_BYTES];

async fn ask_http(
    app: &App,
    method: Method,
    path: &str,
    token: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (u16, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let payload = body.map(|v| v.to_string());
    if let Some(ref text) = payload {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, text.len().to_string());
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = payload.map_or_else(Body::empty, Body::from);
    let mut request = builder.body(body).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
    let response = crate::edge::router(app.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn setup_app(name: &str) -> (crate::unkept::at_the_port::Place, App) {
    let place = crate::unkept::at_the_port::place(name);
    let mut app = place.app().await;
    let mut config = (*app.config).clone();
    config.auth_token = OWNER_TOKEN.to_string();
    app.config = Arc::new(config);
    app.seats = Arc::new(Desk::new("/bin/true", false));
    let hex: String = KEY.iter().map(|b| format!("{b:02x}")).collect();
    let key = json!({ "key": hex }).to_string().into_bytes();
    app.fleet
        .keep(
            crate::turn_identity::KIND,
            crate::turn_identity::KEY.to_string(),
            Some(key),
        )
        .await
        .unwrap();
    (place, app)
}

async fn make_agent(app: &App, name: &str) -> AgentRecord {
    app.fleet
        .create(CreateAgentRequest {
            name: name.to_string(),
            backend: Some("codex".to_string()),
            ..CreateAgentRequest::default()
        })
        .await
        .unwrap()
        .unwrap()
}

async fn turn_token(app: &App, session: &str) -> String {
    let member = app.member(session).unwrap();
    let id = format!("u-{}", crate::ids::hex(8));
    let message = Message {
        id: id.clone(),
        text: "Begin.".to_string(),
        ..Message::default()
    };
    member.agent.send(message, Admission::Queue).await.unwrap();
    let began = Instant::now();
    let turn = loop {
        assert!(began.elapsed() < Duration::from_secs(30), "turn number");
        if let Some(turn) = member
            .agent
            .row(id.clone())
            .await
            .unwrap()
            .and_then(|row| row.turn_number)
        {
            break turn;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let began = Instant::now();
    while matches!(
        member.agent.standing(turn).await.unwrap(),
        Standing::Unknown
    ) {
        assert!(began.elapsed() < Duration::from_secs(30), "turn standing");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    make(&KEY, &member.record.agent_id, turn)
}

async fn seed_desk(app: &App, stopped: Vec<Value>, recent: Vec<Value>) {
    let now_ms = app.clock.now_ms();
    let seconds = now_ms / 1000;
    let desk_json = json!({
        "generated_at": seconds,
        "sessions": 5,
        "errors": [],
        "accounts": [{
            "provider": "claude",
            "alias": "work",
            "display_alias": "work",
            "aliases": ["work"],
            "email": "owner@example.org",
            "plan": "Max",
            "active": true,
            "saved": true,
            "can_switch": true,
            "can_launch": true,
            "checked_at": seconds,
            "windows": [{ "label": "All models · 5-hour", "used": 0.25, "reset": seconds + 3600 }],
        }],
    });
    let list_json = json!({
        "accounts": [],
        "codex": { "accounts": [] },
        "extensions": { "clarp": { "agents": {}, "stopped": [] } },
    });
    let agents_json = json!({
        "agents": { "total": 4, "live": 0, "claude_backed": 0, "by_backend": { "codex": 4 } },
        "stopped": stopped,
    });
    let work_json = json!({ "items": recent });
    let answers = Answers {
        desk: Ok(desk_json),
        list: Ok(list_json),
        work: Ok(work_json),
        agents: Some(agents_json),
    };
    let mut state = app.seats.state.lock().await;
    let kept = state.kept(app).await.unwrap();
    assert!(kept.desk.read(&mut kept.seats, answers, now_ms));
}

fn ids(desk: &Value, field: &str) -> Vec<String> {
    desk[field]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn desk_work_entries_follow_caller_read_scope() {
    let (_place, app) = setup_app("desk-scope-mixed").await;
    let ben = make_agent(&app, "Ben").await;
    let cid = make_agent(&app, "Cid").await;
    let ada = make_agent(&app, "Ada").await;
    let alice = make_agent(&app, "Alice").await;
    let alice_two = make_agent(&app, "Alice Two").await;
    let bob = make_agent(&app, "Bob").await;

    let ben_turn = turn_token(&app, &ben.session).await;
    let cid_turn = turn_token(&app, &cid.session).await;
    let ada_turn = turn_token(&app, &ada.session).await;
    let alice_turn = turn_token(&app, &alice.session).await;
    let alice_two_turn = turn_token(&app, &alice_two.session).await;

    // Bind Ada to her own provider, allow Cid (not Ben) to read her, and assign organizations.
    app.fleet
        .amend(
            ada.session.clone(),
            Amend::Provider {
                codex_home: "/homes/ada".into(),
                codex_provider: "stand-in".into(),
                agy_home: String::new(),
                agy_provider: String::new(),
                cloud_speech: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    app.fleet
        .amend(
            ada.session.clone(),
            Amend::Readers(vec![cid.agent_id.clone()]),
        )
        .await
        .unwrap()
        .unwrap();
    for (session, org) in [
        (&alice.session, "org-alpha"),
        (&alice_two.session, "org-alpha"),
        (&bob.session, "org-beta"),
    ] {
        app.fleet
            .amend(session.clone(), Amend::Org(Some(org.into())))
            .await
            .unwrap()
            .unwrap();
    }

    let stopped_row = |kind: &str, id: &str, name: &str, cwd: &str, msg: &str| {
        json!({
            "kind": kind,
            "cause": "usage_limit",
            "pending": 0,
            "id": id,
            "name": name,
            "backend": "claude",
            "model": "claude-sonnet",
            "account": "work",
            "cwd": cwd,
            "last_message": msg,
            "stopped_at": (app.clock.now_ms() / 1000) as f64,
            "readiness": { "ready": true, "hard": null, "warning": "work could serve it" },
        })
    };
    let recent_row = |id: &str, title: &str, cwd: &str, reason: &str| {
        json!({
            "id": id,
            "provider": "codex",
            "title": title,
            "state": "failed",
            "updated": (app.clock.now_ms() / 1000) as f64,
            "cwd": cwd,
            "live": false,
            "can_resume": true,
            "can_reboot": false,
            "reason": reason,
        })
    };
    seed_desk(
        &app,
        vec![
            stopped_row(
                "clarp",
                &ben.session,
                "Ben",
                "/work/ben",
                "ben-stopped-words",
            ),
            stopped_row(
                "clarp",
                &ada.session,
                "Ada",
                "/work/ada-vault",
                "ada-stopped-words",
            ),
            stopped_row(
                "clarp",
                &alice.session,
                "Alice",
                "/work/alpha",
                "alice-stopped-words",
            ),
            stopped_row(
                "clarp",
                &bob.session,
                "Bob",
                "/work/beta",
                "bob-stopped-words",
            ),
            stopped_row(
                "native",
                "outside-cli-1",
                "Outside Terminal",
                "/home/owner/taxes",
                "outside-stopped-words",
            ),
            stopped_row(
                "clarp",
                "other-host-agent",
                "Other Host",
                "/other/host",
                "other-host-words",
            ),
        ],
        vec![
            recent_row(
                &ben.conversation_id,
                "ben-recent-title",
                "/work/ben",
                "ben-recent-reason",
            ),
            recent_row(
                &ada.conversation_id,
                "ada-recent-title",
                "/work/ada-vault",
                "ada-recent-reason",
            ),
            recent_row(
                &alice.conversation_id,
                "alice-recent-title",
                "/work/alpha",
                "alice-recent-reason",
            ),
            recent_row(
                &bob.conversation_id,
                "bob-recent-title",
                "/work/beta",
                "bob-recent-reason",
            ),
            recent_row(
                "outside-thread-9",
                "outside-recent-title",
                "/home/owner/taxes",
                "outside-recent-reason",
            ),
        ],
    )
    .await;

    let tools_token = crate::tool_token(OWNER_TOKEN);

    // Pair one direct owner device and one unconfirmed agent-paired device.
    let owner_code = app
        .fleet
        .issue("Owner Phone".into(), Scope::Full, 300)
        .await
        .unwrap()
        .unwrap();
    let owner_phone = app
        .fleet
        .exchange(owner_code.code, "Owner Phone".into())
        .await
        .unwrap()
        .unwrap();
    let agent_code = app
        .fleet
        .issue_for(
            "Agent Phone".into(),
            Scope::Full,
            300,
            Some(format!("agent:{}", ben.session)),
        )
        .await
        .unwrap()
        .unwrap();
    let agent_phone = app
        .fleet
        .exchange(agent_code.code, "Agent Phone".into())
        .await
        .unwrap()
        .unwrap();

    // 1. Direct owner terminal and direct owner device receive full desk unchanged.
    for token in [OWNER_TOKEN, owner_phone.token.as_str()] {
        let (status, desk) = ask_http(&app, Method::GET, "/hotseat/desk", token, &[], None).await;
        assert_eq!(status, 200, "{desk}");
        assert_eq!(ids(&desk, "stopped_work").len(), 6, "{desk}");
        assert_eq!(ids(&desk, "recent_work").len(), 5, "{desk}");
        let text = desk.to_string();
        for expected in [
            "outside-stopped-words",
            "outside-recent-title",
            "Outside Terminal",
            "claude --resume outside-cli-1",
            "ada-stopped-words",
            "ada-recent-title",
            "alice-stopped-words",
            "bob-stopped-words",
        ] {
            assert!(text.contains(expected), "owner missing {expected}: {desk}");
        }
    }

    // 2. Personal unbound agent Ben sees only his readable personal Pod chat.
    let (status, ben_desk) = ask_http(
        &app,
        Method::GET,
        "/hotseat/desk",
        &tools_token,
        &[("x-clarp-turn", &ben_turn)],
        None,
    )
    .await;
    assert_eq!(status, 200, "{ben_desk}");
    assert_eq!(ids(&ben_desk, "stopped_work"), vec![ben.session.clone()]);
    assert_eq!(
        ids(&ben_desk, "recent_work"),
        vec![ben.conversation_id.clone()]
    );
    let ben_text = ben_desk.to_string();
    for forbidden in [
        "ada-stopped-words",
        "ada-recent-title",
        "ada-recent-reason",
        "/work/ada-vault",
        "alice-stopped-words",
        "alice-recent-title",
        "bob-stopped-words",
        "bob-recent-title",
        "outside-stopped-words",
        "outside-recent-title",
        "outside-recent-reason",
        "Outside Terminal",
        "outside-cli-1",
        "outside-thread-9",
        "/home/owner/taxes",
        "other-host-words",
    ] {
        assert!(
            !ben_text.contains(forbidden),
            "ben desk leaked {forbidden}: {ben_desk}"
        );
    }

    // 3. Cid (explicit reader of Ada) and Ada herself see Ben and Ada, never org or outside-Pod.
    for (label, turn) in [("cid", &cid_turn), ("ada", &ada_turn)] {
        let (status, desk) = ask_http(
            &app,
            Method::GET,
            "/hotseat/desk",
            &tools_token,
            &[("x-clarp-turn", turn)],
            None,
        )
        .await;
        assert_eq!(status, 200, "{label}: {desk}");
        assert_eq!(
            ids(&desk, "stopped_work"),
            vec![ben.session.clone(), ada.session.clone()],
            "{label}"
        );
        assert_eq!(
            ids(&desk, "recent_work"),
            vec![ben.conversation_id.clone(), ada.conversation_id.clone()],
            "{label}"
        );
        let text = desk.to_string();
        for forbidden in [
            "alice-stopped-words",
            "bob-stopped-words",
            "outside-stopped-words",
            "outside-recent-title",
            "Outside Terminal",
            "other-host-words",
        ] {
            assert!(!text.contains(forbidden), "{label} leaked {forbidden}");
        }
    }

    // 4. Org-bound agents Alice and Alice Two see only org-alpha work.
    for (label, turn) in [("alice", &alice_turn), ("alice_two", &alice_two_turn)] {
        let (status, desk) = ask_http(
            &app,
            Method::GET,
            "/hotseat/desk",
            &tools_token,
            &[("x-clarp-turn", turn)],
            None,
        )
        .await;
        assert_eq!(status, 200, "{label}: {desk}");
        assert_eq!(
            ids(&desk, "stopped_work"),
            vec![alice.session.clone()],
            "{label}"
        );
        assert_eq!(
            ids(&desk, "recent_work"),
            vec![alice.conversation_id.clone()],
            "{label}"
        );
        let text = desk.to_string();
        for forbidden in [
            "ben-stopped-words",
            "ben-recent-title",
            "ada-stopped-words",
            "ada-recent-title",
            "bob-stopped-words",
            "bob-recent-title",
            "outside-stopped-words",
            "outside-recent-title",
            "Outside Terminal",
            "other-host-words",
        ] {
            assert!(!text.contains(forbidden), "{label} leaked {forbidden}");
        }
    }

    // 5. Unattributed tools token, marked app action, and unconfirmed agent-paired device
    //    cannot see private, org, or outside-Pod entries (and empty work rows on a mixed Host).
    for (label, token, headers) in [
        ("unattributed-tools", tools_token.as_str(), &[][..]),
        (
            "marked-app-action",
            owner_phone.token.as_str(),
            &[("x-pod-agent-action", "1")][..],
        ),
        ("unconfirmed-device", agent_phone.token.as_str(), &[][..]),
    ] {
        let (status, desk) =
            ask_http(&app, Method::GET, "/hotseat/desk", token, headers, None).await;
        assert_eq!(status, 200, "{label}: {desk}");
        assert_eq!(ids(&desk, "stopped_work"), Vec::<String>::new(), "{label}");
        assert_eq!(ids(&desk, "recent_work"), Vec::<String>::new(), "{label}");
    }

    // Confirming the agent-paired device restores direct owner access.
    app.fleet
        .confirm(agent_phone.device_id.clone())
        .await
        .unwrap()
        .unwrap();
    let (status, confirmed_desk) = ask_http(
        &app,
        Method::GET,
        "/hotseat/desk",
        &agent_phone.token,
        &[],
        None,
    )
    .await;
    assert_eq!(status, 200, "{confirmed_desk}");
    assert_eq!(ids(&confirmed_desk, "stopped_work").len(), 6);
    assert_eq!(ids(&confirmed_desk, "recent_work").len(), 5);

    // 6. Active client-control command from Ben scopes the owner's device to Ben's read scope
    //    even without X-Pod-Agent-Action, and releases full scope after receipt.
    let (status, synced) = ask_http(
        &app,
        Method::POST,
        "/client-control/state",
        &owner_phone.token,
        &[],
        Some(json!({
            "device_id": "owner-ios",
            "name": "Owner Phone",
            "platform": "ios",
            "settings": {},
            "supported_actions": ["window.pointer"],
        })),
    )
    .await;
    assert_eq!(status, 200, "{synced}");
    let (status, dispatched) = ask_http(
        &app,
        Method::POST,
        "/client-control/commands",
        &tools_token,
        &[("x-clarp-turn", &ben_turn)],
        Some(json!({
            "target": "owner-ios",
            "action": "window.pointer",
            "params": {},
        })),
    )
    .await;
    assert_eq!(status, 200, "{dispatched}");
    let command_id = dispatched["commands"][0]["command_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, pending) = ask_http(
        &app,
        Method::GET,
        "/client-control/devices/owner-ios/pending",
        &owner_phone.token,
        &[],
        None,
    )
    .await;
    assert_eq!(status, 200, "{pending}");
    let (status, driven_desk) = ask_http(
        &app,
        Method::GET,
        "/hotseat/desk",
        &owner_phone.token,
        &[],
        None,
    )
    .await;
    assert_eq!(status, 200, "{driven_desk}");
    assert_eq!(ids(&driven_desk, "stopped_work"), vec![ben.session.clone()]);
    assert_eq!(
        ids(&driven_desk, "recent_work"),
        vec![ben.conversation_id.clone()]
    );
    let (status, acked) = ask_http(
        &app,
        Method::POST,
        &format!("/client-control/commands/{command_id}/receipt"),
        &owner_phone.token,
        &[],
        Some(json!({ "device_id": "owner-ios", "status": "applied" })),
    )
    .await;
    assert_eq!(status, 200, "{acked}");
    let (status, restored_desk) = ask_http(
        &app,
        Method::GET,
        "/hotseat/desk",
        &owner_phone.token,
        &[],
        None,
    )
    .await;
    assert_eq!(status, 200, "{restored_desk}");
    assert_eq!(ids(&restored_desk, "stopped_work").len(), 6);
    assert_eq!(ids(&restored_desk, "recent_work").len(), 5);

    // 7. Peer Host sees only readable personal Pod chats, never bound/org/outside-Pod.
    let (status, peer_desk) = ask_http(
        &app,
        Method::GET,
        "/hotseat/desk",
        OWNER_TOKEN,
        &[("x-clarp-peer", "elsewhere")],
        None,
    )
    .await;
    assert_eq!(status, 200, "{peer_desk}");
    assert_eq!(ids(&peer_desk, "stopped_work"), vec![ben.session.clone()]);
    assert_eq!(
        ids(&peer_desk, "recent_work"),
        vec![ben.conversation_id.clone()]
    );
}

#[tokio::test]
async fn personal_only_host_still_omits_outside_pod_sessions_for_agents() {
    let (_place, app) = setup_app("desk-scope-personal").await;
    let ben = make_agent(&app, "Ben").await;
    seed_desk(
        &app,
        vec![
            json!({
                "kind": "clarp",
                "cause": "usage_limit",
                "id": ben.session,
                "name": "Ben",
                "backend": "claude",
                "cwd": "/work/ben",
                "last_message": "ben-words",
                "stopped_at": (app.clock.now_ms() / 1000) as f64,
            }),
            json!({
                "kind": "native",
                "cause": "usage_limit",
                "id": "outside-cli-only",
                "name": "Personal CLI",
                "backend": "claude",
                "cwd": "/home/owner/notes",
                "last_message": "owner-outside-secret",
                "stopped_at": (app.clock.now_ms() / 1000) as f64,
            }),
        ],
        vec![
            json!({
                "id": ben.conversation_id,
                "provider": "codex",
                "title": "ben-recent",
                "state": "failed",
                "cwd": "/work/ben",
                "can_resume": true,
            }),
            json!({
                "id": "outside-thread-only",
                "provider": "codex",
                "title": "owner-outside-title",
                "state": "failed",
                "cwd": "/home/owner/notes",
                "can_resume": true,
                "reason": "owner-outside-reason",
            }),
        ],
    )
    .await;

    let tools_token = crate::tool_token(OWNER_TOKEN);
    let ben_turn = turn_token(&app, &ben.session).await;

    // Owner sees everything including outside-Pod sessions.
    let (status, owner_desk) =
        ask_http(&app, Method::GET, "/hotseat/desk", OWNER_TOKEN, &[], None).await;
    assert_eq!(status, 200, "{owner_desk}");
    assert_eq!(ids(&owner_desk, "stopped_work").len(), 2);
    assert_eq!(ids(&owner_desk, "recent_work").len(), 2);
    assert!(owner_desk.to_string().contains("owner-outside-secret"));
    assert!(owner_desk.to_string().contains("owner-outside-title"));

    // Personal agent and unattributed tool see Ben's Pod session, never outside-Pod sessions.
    for (label, headers) in [
        ("ben", &[("x-clarp-turn", ben_turn.as_str())][..]),
        ("tools", &[][..]),
    ] {
        let (status, desk) = ask_http(
            &app,
            Method::GET,
            "/hotseat/desk",
            &tools_token,
            headers,
            None,
        )
        .await;
        assert_eq!(status, 200, "{label}: {desk}");
        assert_eq!(
            ids(&desk, "stopped_work"),
            vec![ben.session.clone()],
            "{label}"
        );
        assert_eq!(
            ids(&desk, "recent_work"),
            vec![ben.conversation_id.clone()],
            "{label}"
        );
        let text = desk.to_string();
        for forbidden in [
            "owner-outside-secret",
            "owner-outside-title",
            "owner-outside-reason",
            "Personal CLI",
            "outside-cli-only",
            "outside-thread-only",
            "/home/owner/notes",
        ] {
            assert!(!text.contains(forbidden), "{label} leaked {forbidden}");
        }
    }
}
