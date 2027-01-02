//! What the owner decides in an organization, what it decides itself, and how agents change it.

use axum::http::Method;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::Origin;
use serde_json::{Value, json};

use super::{KEPT, Left, Settings, chosen, read};
use crate::org::testing::{Host, OrgServer, Scratch, done};

fn asked(asked: Value, left: Left, managed: bool) -> Result<Settings, String> {
    let fields = asked.as_object().unwrap();
    chosen(Settings::default(), left, managed, fields).map_err(|why| why.code)
}

#[test]
fn what_the_organization_decides_the_owner_does_not_loosen() {
    let (mine, theirs) = (
        Left {
            contact_details: true,
            personal_agent_read: true,
        },
        Left::default(),
    );
    let opens = json!({
        "scrub_contact_info": false,
        "scrub_secrets": false,
        "personal_agent_read": true,
        "room_full_access": true,
        "org_agents_reach_owner": true,
    });
    assert_eq!(
        asked(opens.clone(), mine, false),
        Ok(Settings {
            scrub_contact_info: false,
            scrub_secrets: Some(false),
            personal_agent_read: true,
            room_full_access: true,
            org_agents_reach_owner: true,
        })
    );
    for one in ["scrub_contact_info", "personal_agent_read"] {
        let alone = json!({ one: opens[one] });
        assert_eq!(
            asked(alone, theirs, false),
            Err("org_policy_forbids".to_owned()),
            "{one}"
        );
    }
    // On a managed Host, room_full_access and org_agents_reach_owner are refused.
    for one in ["room_full_access", "org_agents_reach_owner"] {
        for val in [true, false] {
            assert_eq!(
                asked(json!({ one: val }), mine, true),
                Err("host_is_managed".to_owned()),
                "{one}={val}"
            );
        }
    }
    // Whoever wants it stricter than it has to be may always have that.
    let closes = json!({
        "scrub_contact_info": true,
        "scrub_secrets": true,
        "personal_agent_read": false,
        "room_full_access": false,
        "org_agents_reach_owner": false,
    });
    assert_eq!(
        asked(closes, theirs, false),
        Ok(Settings {
            scrub_contact_info: true,
            scrub_secrets: Some(true),
            personal_agent_read: false,
            room_full_access: false,
            org_agents_reach_owner: false,
        })
    );
    for wrong in [
        json!({ "scrub_contact_info": "yes" }),
        json!({ "scrub_secrets": 1 }),
        json!({ "room_full_access": "on" }),
        json!({ "contact_details": true }),
    ] {
        assert_eq!(
            asked(wrong.clone(), mine, false),
            Err("invalid_request".to_owned()),
            "{wrong}"
        );
    }
    assert_eq!(
        asked(json!({}), mine, false),
        Err("empty_update".to_owned())
    );
}

#[test]
fn a_setting_that_cannot_be_read_is_the_strict_one() {
    let folder = Scratch::new("settings-kept");
    assert_eq!(read(folder.path()), Settings::default());
    let write = |words: &str| std::fs::write(folder.path().join(KEPT), words).unwrap();
    // What it does not name is as it is where nothing was chosen.
    for (kept, expected) in [
        (
            r#"{"personal_agent_read": false}"#,
            Settings {
                personal_agent_read: false,
                ..Settings::default()
            },
        ),
        (
            r#"{"scrub_contact_info": true, "scrub_secrets": false, "room_full_access": true}"#,
            Settings {
                scrub_contact_info: true,
                scrub_secrets: Some(false),
                room_full_access: true,
                ..Settings::default()
            },
        ),
    ] {
        write(kept);
        assert_eq!(read(folder.path()), expected, "{kept}");
    }
    for damaged in [
        "",
        "{",
        r#"{"personal_agent_read": "true"}"#,
        r#"{"room_full_access": 1}"#,
        "[]",
    ] {
        write(damaged);
        assert_eq!(read(folder.path()), Settings::STRICT, "{damaged}");
    }
}

/// Alice's Host in two organizations, with an agent that works for each and one of her own.
async fn scene(name: &str) -> (Host, OrgServer, OrgServer) {
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    for org in [&alpha, &beta] {
        org.person("alice", "member");
    }
    let host = Host::new(name).await;
    for org in [&alpha, &beta] {
        host.joins(org, "usr-alice").await;
    }
    host.agent("agent-alice", Some("org-alpha")).await;
    host.agent("agent-beta", Some("org-beta")).await;
    host.agent("agent-own", None).await;
    (host, alpha, beta)
}

const ALPHA: &str = "/orgs/org-alpha/settings";
const BETA: &str = "/orgs/org-beta/settings";

/// Has an organization leave both policy-governed questions to its members, or decide them again.
async fn leaves(host: &Host, org: &OrgServer, to_owner: bool) {
    let policy = [
        ("contact_details", "scrub"),
        ("personal_agent_read", "never"),
    ];
    host.goes_by(org, |now| {
        for (name, strict) in policy {
            let value = if to_owner { "owner_decides" } else { strict };
            now.insert(name.to_owned(), json!(value));
        }
    })
    .await;
}

#[tokio::test]
async fn the_owner_in_person_decides_and_only_where_it_is_left_to_them() {
    let (host, alpha, beta) = scene("settings-owner").await;
    let show = async |path: &str| done(host.asks(Method::GET, path, Value::Null).await);
    let now = show(ALPHA).await;
    assert_eq!(
        (
            &now["scrub_contact_info"],
            &now["scrub_secrets"],
            &now["personal_agent_read"],
            &now["room_full_access"],
            &now["org_agents_reach_owner"],
        ),
        (
            &json!(true),
            &json!(true),
            &json!(false),
            &json!(false),
            &json!(false),
        ),
        "{now}"
    );
    assert_eq!(now["decided_by"]["scrub_contact_info"], "organization");
    assert_eq!(now["decided_by"]["scrub_secrets"], "owner");
    assert_eq!(now["decided_by"]["room_full_access"], "owner");
    assert_eq!(now["decided_by"]["org_agents_reach_owner"], "owner");
    let keep = json!({ "scrub_contact_info": false });
    let (status, said) = host.asks(Method::PATCH, ALPHA, keep).await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("org_policy_forbids")),
        "{said}"
    );

    for org in [&alpha, &beta] {
        leaves(&host, org, true).await;
    }
    let now = show(ALPHA).await;
    assert_eq!(
        (&now["scrub_contact_info"], &now["personal_agent_read"]),
        (&json!(false), &json!(true)),
        "{now}"
    );
    assert_eq!(now["policy"]["contact_details"], "owner_decides");

    // Toggle all five settings on/off in both directions.
    let opened = done(
        host.asks(
            Method::PATCH,
            ALPHA,
            json!({
                "scrub_secrets": false,
                "room_full_access": true,
                "org_agents_reach_owner": true,
            }),
        )
        .await,
    );
    assert_eq!(
        (
            &opened["scrub_secrets"],
            &opened["room_full_access"],
            &opened["org_agents_reach_owner"],
        ),
        (&json!(false), &json!(true), &json!(true)),
        "{opened}"
    );
    // What holds in one organization changes nothing in another.
    let other = show(BETA).await;
    assert_eq!(
        (
            &other["scrub_secrets"],
            &other["room_full_access"],
            &other["org_agents_reach_owner"],
        ),
        (&json!(true), &json!(false), &json!(false)),
        "{other}"
    );

    let strict = json!({
        "scrub_contact_info": true,
        "scrub_secrets": true,
        "personal_agent_read": false,
        "room_full_access": false,
        "org_agents_reach_owner": false,
    });
    let changed = done(host.asks(Method::PATCH, ALPHA, strict).await);
    assert_eq!(
        (
            &changed["scrub_contact_info"],
            &changed["scrub_secrets"],
            &changed["personal_agent_read"],
            &changed["room_full_access"],
            &changed["org_agents_reach_owner"],
        ),
        (
            &json!(true),
            &json!(true),
            &json!(false),
            &json!(false),
            &json!(false),
        )
    );
    assert!(
        changed["note"].as_str().unwrap().contains("shared already"),
        "{changed}"
    );

    let on = json!({ "personal_agent_read": true });
    let changed = done(host.asks(Method::PATCH, ALPHA, on).await);
    assert_eq!(changed["personal_agent_read"], true);

    // Policy tightening holds at once, while the owner's choice is remembered.
    leaves(&host, &alpha, false).await;
    let now = show(ALPHA).await;
    assert_eq!(now["personal_agent_read"], false);
    assert_eq!(now["chosen"]["personal_agent_read"], true);
}

#[tokio::test]
async fn a_managed_host_leaves_out_and_refuses_personal_computer_switches() {
    let (host, _alpha, _beta) = scene("settings-managed").await;
    host.app.org.host().require_bundle();

    let now = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert!(now.get("room_full_access").is_none(), "{now}");
    assert!(now.get("org_agents_reach_owner").is_none(), "{now}");
    assert!(now["decided_by"].get("room_full_access").is_none(), "{now}");
    assert!(
        now["decided_by"].get("org_agents_reach_owner").is_none(),
        "{now}"
    );
    assert!(now["chosen"].get("room_full_access").is_none(), "{now}");
    assert_eq!(now["scrub_secrets"], true);

    for field in ["room_full_access", "org_agents_reach_owner"] {
        let (status, said) = host
            .asks(Method::PATCH, ALPHA, json!({ field: true }))
            .await;
        assert_eq!(
            (status, &said["error"]),
            (409, &json!("host_is_managed")),
            "{field}: {said}"
        );
    }
}

#[tokio::test]
async fn agents_change_settings_in_the_owners_own_turn_and_put_a_card_otherwise() {
    let (host, alpha, _beta) = scene("settings-agents").await;
    leaves(&host, &alpha, true).await;

    // Another organization's agent and unverified callers are refused with no card.
    let open = json!({ "room_full_access": true });
    let (status, said) = host
        .agent_asks("agent-beta", Method::PATCH, ALPHA, open.clone())
        .await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("other_organization")),
        "{said}"
    );
    let (status, said) = host.nobody_asks(Method::PATCH, ALPHA, open.clone()).await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("owner_only")),
        "{said}"
    );

    // They may read how it stands, except for another organization.
    assert_eq!(
        host.agent_asks("agent-alice", Method::GET, ALPHA, Value::Null)
            .await
            .0,
        200
    );
    assert_eq!(
        host.agent_asks("agent-alice", Method::GET, BETA, Value::Null)
            .await
            .0,
        403
    );

    // Outside the owner's own turn (triggered by automation / another person), an agent puts a card.
    host.turns_run().await;
    let alice = host.app.member("agent-alice").unwrap();
    host.began(
        "agent-alice",
        &alice,
        Message {
            id: "u-from-trigger".into(),
            text: "A teammate asked to enable full access.".into(),
            origin: Origin::Trigger {
                name: "automation".into(),
            },
            in_person: false,
            ..Message::default()
        },
    )
    .await;
    let asked = host
        .admin(
            "agent-alice",
            &[
                "org",
                "settings",
                "--room-full-access",
                "on",
                "--secrets",
                "keep",
            ],
        )
        .await;
    assert_eq!(asked.exit, 0, "{asked:?}");
    assert_eq!(asked.out["room_full_access"], false, "not applied yet");
    assert_eq!(asked.out["scrub_secrets"], true, "not applied yet");
    let decision_id = asked.out["asked"]["decision_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!decision_id.is_empty(), "{asked:?}");

    // The card is in the Host's words in both languages and cannot be accepted by any agent.
    let cards = crate::library::decisions_of(&host.app, "agent-alice");
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(
        cards[0]["decision"]["said"]["key"],
        "org.ask.change_settings"
    );
    let resolve = format!("/decisions/{decision_id}/resolve");
    let yes = json!({
        "choice": "accepted",
        "expected_revision": cards[0]["decision"]["revision"],
    });
    for session in ["agent-alice", "agent-own"] {
        let mut on_behalf = yes.clone();
        on_behalf["on_behalf_session"] = json!(session);
        for body in [yes.clone(), on_behalf] {
            let (status, _) = host.agent_asks(session, Method::POST, &resolve, body).await;
            assert_eq!(
                status, 403,
                "{session} must not approve owner settings card"
            );
        }
    }
    let still = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(still["room_full_access"], false);

    // Owner accepts the card in person -> settings update immediately.
    done(host.asks(Method::POST, &resolve, yes).await);
    let after = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(after["room_full_access"], true, "{after}");
    assert_eq!(after["scrub_secrets"], false, "{after}");

    // In the owner's own turn, a personal or org agent changes settings directly with no card.
    host.turns_end().await;
    host.turns_run().await;
    let own = host.app.member("agent-own").unwrap();
    host.began(
        "agent-own",
        &own,
        Message {
            id: "u-owner-direct".into(),
            text: "Turn room full access back off and let org agents reach my things.".into(),
            in_person: true,
            ..Message::default()
        },
    )
    .await;
    let direct = host
        .admin(
            "agent-own",
            &[
                "org",
                "settings",
                "--org",
                "org-alpha",
                "--room-full-access",
                "off",
                "--org-agents-reach-owner",
                "on",
            ],
        )
        .await;
    assert_eq!(direct.exit, 0, "{direct:?}");
    assert!(direct.out.get("asked").is_none(), "{direct:?}");
    assert_eq!(direct.out["room_full_access"], false);
    assert_eq!(direct.out["org_agents_reach_owner"], true);
    assert!(direct.out["note"].as_str().is_some(), "{direct:?}");
    host.turns_end().await;
}

#[tokio::test]
async fn before_sharing_from_org_server_is_followed_until_changed_and_never_overwritten_by_events()
{
    let (host, _alpha, _beta) = scene("settings-before-sharing").await;
    let member = host.app.org.reach("org-alpha").unwrap();

    // Default when neither local choice nor /v1/me sets it: effective true, chosen null.
    assert!(member.scrub_secrets());
    let shown = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(shown["scrub_secrets"], true);
    assert_eq!(shown["chosen"]["scrub_secrets"], Value::Null);

    // /v1/me reporting before_sharing="keep" applies while unset, and chosen stays null.
    member.set_before_sharing(Some(false));
    assert!(!member.scrub_secrets());
    let shown = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(shown["scrub_secrets"], false);
    assert_eq!(shown["chosen"]["scrub_secrets"], Value::Null);

    // A later /v1/me refresh reporting before_sharing="clean" restores true while still unset.
    member.set_before_sharing(Some(true));
    assert!(member.scrub_secrets());
    let shown = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(shown["scrub_secrets"], true);
    assert_eq!(shown["chosen"]["scrub_secrets"], Value::Null);

    // Explicit PATCH on this Host persists the owner's choice; subsequent me_updated refreshes
    // (such as changing new_devices while account before_sharing is "keep") MUST NOT overwrite it.
    done(
        host.asks(Method::PATCH, ALPHA, json!({ "scrub_secrets": true }))
            .await,
    );
    member.set_before_sharing(Some(false));
    assert!(member.scrub_secrets());
    let shown = done(host.asks(Method::GET, ALPHA, Value::Null).await);
    assert_eq!(shown["scrub_secrets"], true);
    assert_eq!(shown["chosen"]["scrub_secrets"], true);
}

#[tokio::test]
async fn device_trust_enforced_for_settings_changes() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt as _;

    use crate::pairing::Scope;

    let (host, alpha, _beta) = scene("settings-device-trust").await;
    leaves(&host, &alpha, true).await;
    let with_token = |base: &crate::edge::App| {
        let mut cfg = (*base.config).clone();
        cfg.auth_token = "test-owner-token".to_string();
        let mut out = base.clone();
        out.config = std::sync::Arc::new(cfg);
        out
    };
    let app = with_token(&host.app);

    let ask_as = async |target: &crate::edge::App,
                        token: &str,
                        agent_action: bool,
                        body: Value|
           -> (u16, Value) {
        let payload = body.to_string();
        let mut req = Request::builder()
            .method(Method::PATCH)
            .uri(ALPHA)
            .header("content-type", "application/json")
            .header("content-length", payload.len().to_string())
            .header("authorization", format!("Bearer {token}"));
        if agent_action {
            req = req.header("x-pod-agent-action", "1");
        }
        let req = req.body(Body::from(payload)).unwrap();
        let resp = crate::edge::router(target.clone())
            .oneshot(req)
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    };

    // 1. Unconfirmed agent-paired phone -> 403 device_unconfirmed, changes nothing.
    let by = Some("agent:agent-own".to_owned());
    let code = app
        .fleet
        .issue_for("Agent Phone".to_owned(), Scope::Full, 60, by)
        .await
        .unwrap()
        .unwrap()
        .code;
    let agent_dev = app
        .fleet
        .exchange(code, String::new())
        .await
        .unwrap()
        .unwrap();
    let (status, said) = ask_as(
        &app,
        &agent_dev.token,
        false,
        json!({ "room_full_access": true }),
    )
    .await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("device_unconfirmed")),
        "{said}"
    );
    assert_eq!(
        done(host.asks(Method::GET, ALPHA, Value::Null).await)["room_full_access"],
        false
    );

    // 2. Owner's own phone (paired directly, not by an agent) -> applies immediately.
    let own_code = app
        .fleet
        .issue_for("Own Phone".to_owned(), Scope::Full, 60, None)
        .await
        .unwrap()
        .unwrap()
        .code;
    let own_dev = app
        .fleet
        .exchange(own_code, String::new())
        .await
        .unwrap()
        .unwrap();
    let (status, said) = ask_as(
        &app,
        &own_dev.token,
        false,
        json!({ "room_full_access": true }),
    )
    .await;
    assert_eq!(status, 200, "{said}");
    assert!(said.get("asked").is_none(), "{said}");
    assert_eq!(said["room_full_access"], true);

    // 3. Same own phone while an agent uses it (X-Pod-Agent-Action: 1) -> puts a card, changes nothing.
    let (status, said) = ask_as(
        &app,
        &own_dev.token,
        true,
        json!({ "org_agents_reach_owner": true }),
    )
    .await;
    assert_eq!(status, 200, "{said}");
    assert!(said["asked"]["decision_id"].is_string(), "{said}");
    assert_eq!(said["org_agents_reach_owner"], false);

    // 4. Confirming the agent-paired phone lifts the refusal -> changes immediately.
    app.fleet
        .confirm(agent_dev.device_id.clone())
        .await
        .unwrap()
        .unwrap();
    let (status, said) = ask_as(
        &app,
        &agent_dev.token,
        false,
        json!({ "org_agents_reach_owner": true }),
    )
    .await;
    assert_eq!(status, 200, "{said}");
    assert!(said.get("asked").is_none(), "{said}");
    assert_eq!(said["org_agents_reach_owner"], true);
}
