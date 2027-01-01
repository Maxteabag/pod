//! What the owner decides in an organization, and what it decides itself.

use axum::http::Method;
use serde_json::{Value, json};

use super::{KEPT, Left, Settings, chosen, read};
use crate::org::testing::{Host, OrgServer, Scratch, done};

fn asked(asked: Value, left: Left) -> Result<Settings, String> {
    let fields = asked.as_object().unwrap();
    chosen(Settings::default(), left, fields).map_err(|why| why.code)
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
    let opens = json!({ "scrub_contact_info": false, "personal_agent_read": true });
    assert_eq!(
        asked(opens.clone(), mine),
        Ok(Settings {
            scrub_contact_info: false,
            personal_agent_read: true,
        })
    );
    for one in ["scrub_contact_info", "personal_agent_read"] {
        let alone = json!({ one: opens[one] });
        assert_eq!(
            asked(alone, theirs),
            Err("org_policy_forbids".to_owned()),
            "{one}"
        );
    }
    // Whoever wants it stricter than it has to be may always have that.
    let closes = json!({ "scrub_contact_info": true, "personal_agent_read": false });
    assert_eq!(
        asked(closes, theirs),
        Ok(Settings {
            scrub_contact_info: true,
            personal_agent_read: false,
        })
    );
    for wrong in [
        json!({ "scrub_contact_info": "yes" }),
        json!({ "contact_details": true }),
    ] {
        assert_eq!(
            asked(wrong.clone(), mine),
            Err("invalid_request".to_owned()),
            "{wrong}"
        );
    }
    assert_eq!(asked(json!({}), mine), Err("empty_update".to_owned()));
}

#[test]
fn a_setting_that_cannot_be_read_is_the_strict_one() {
    let folder = Scratch::new("settings-kept");
    assert_eq!(read(folder.path()), Settings::default());
    let write = |words: &str| std::fs::write(folder.path().join(KEPT), words).unwrap();
    // What it does not name is as it is where nothing was chosen.
    for (kept, scrubs, reads) in [
        (r#"{"personal_agent_read": false}"#, false, false),
        (r#"{"scrub_contact_info": true}"#, true, true),
    ] {
        write(kept);
        let chosen = Settings {
            scrub_contact_info: scrubs,
            personal_agent_read: reads,
        };
        assert_eq!(read(folder.path()), chosen, "{kept}");
    }
    for damaged in ["", "{", r#"{"personal_agent_read": "true"}"#, "[]"] {
        write(damaged);
        assert_eq!(read(folder.path()), Settings::STRICT, "{damaged}");
    }
}

/// Alice's Host in two organizations, with an agent that works for one of them and one of her own.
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
    host.agent("agent-own", None).await;
    (host, alpha, beta)
}

const ALPHA: &str = "/orgs/org-alpha/settings";
const BETA: &str = "/orgs/org-beta/settings";

/// Has an organization leave both questions to its members, or decide them again.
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
        (&now["scrub_contact_info"], &now["personal_agent_read"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(now["decided_by"]["scrub_contact_info"], "organization");
    let keep = json!({ "scrub_contact_info": false });
    let (status, said) = host.asks(Method::PATCH, ALPHA, keep.clone()).await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("org_policy_forbids")),
        "{said}"
    );

    for org in [&alpha, &beta] {
        leaves(&host, org, true).await;
    }
    let now = show(ALPHA).await;
    // At first contact details stay in, and agents of the owner's own read what is published.
    assert_eq!(
        (&now["scrub_contact_info"], &now["personal_agent_read"]),
        (&json!(false), &json!(true)),
        "{now}"
    );
    assert_eq!(now["policy"]["contact_details"], "owner_decides");
    let strict = json!({ "scrub_contact_info": true, "personal_agent_read": false });
    let changed = done(host.asks(Method::PATCH, ALPHA, strict).await);
    assert_eq!(
        (
            &changed["scrub_contact_info"],
            &changed["personal_agent_read"]
        ),
        (&json!(true), &json!(false))
    );
    assert!(
        changed["note"].as_str().unwrap().contains("shared already"),
        "{changed}"
    );
    // What holds in one organization changes nothing in another.
    let other = show(BETA).await;
    assert_eq!(
        (&other["scrub_contact_info"], &other["personal_agent_read"]),
        (&json!(false), &json!(true))
    );
    let on = json!({ "personal_agent_read": true });
    let changed = done(host.asks(Method::PATCH, ALPHA, on).await);
    assert_eq!(changed["personal_agent_read"], true);

    // Its word holds at once, whatever was chosen, and what was chosen is not forgotten.
    leaves(&host, &alpha, false).await;
    let now = show(ALPHA).await;
    assert_eq!(now["personal_agent_read"], false);
    assert_eq!(now["chosen"]["personal_agent_read"], true);
}

#[tokio::test]
async fn no_agent_changes_a_setting_and_no_card_is_shown_for_it() {
    let (host, alpha, _beta) = scene("settings-agents").await;
    leaves(&host, &alpha, true).await;
    let on = json!({ "personal_agent_read": true });
    for agent in ["agent-alice", "agent-own"] {
        let (status, said) = host
            .agent_asks(agent, Method::PATCH, ALPHA, on.clone())
            .await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("owner_only")),
            "{agent}: {said}"
        );
    }
    let (status, _) = host.nobody_asks(Method::PATCH, ALPHA, on).await;
    assert_eq!(status, 403);
    let asked = done(
        host.asks(Method::GET, "/artifacts?type=decision", Value::Null)
            .await,
    );
    assert_eq!(asked["artifacts"], json!([]), "{asked}");
    // They may read how it stands, but for what is another organization's.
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
}
