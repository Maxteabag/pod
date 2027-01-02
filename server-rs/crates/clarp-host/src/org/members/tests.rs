//! Joining organizations beside each other, and what each of them governs.

mod renewal;

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use axum::http::Method;
use serde_json::{Value, json};

use super::*;
use crate::fleet::AgentRecord;
use crate::org::testing::{Host, OrgServer, Scratch, until};

fn row<'a>(answer: &'a Value, org_id: &str) -> &'a Value {
    let rows = answer["orgs"].as_array().unwrap();
    rows.iter().find(|row| row["org_id"] == org_id).unwrap()
}

/// What the Host was started with, where nothing was named.
fn own(gateway: &GatewayConfig) -> HostsOwn<'_> {
    HostsOwn { url: None, gateway }
}

#[tokio::test]
async fn two_organizations_are_joined_side_by_side_and_their_sign_ins_stay_here() {
    let host = Host::new("orgs-side-by-side").await;
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    // One by an invitation, whose link says it all; the other by a member's own sign-in.
    let link = alpha.invitation("alice", &[]);
    let (status, said) = host
        .asks(Method::POST, "/orgs", json!({ "link": link }))
        .await;
    assert_eq!(status, 201, "{said}");
    assert_eq!(said["org"]["policy"]["verified"], true, "{said}");
    beta.person("alice", "admin");
    host.joins(&beta, "usr-alice").await;

    let (status, listed) = host.asks(Method::GET, "/orgs", Value::Null).await;
    assert_eq!(status, 200);
    let (one, other) = (row(&listed, "org-alpha"), row(&listed, "org-beta"));
    assert_eq!(one["name"], "Organization alpha");
    assert_eq!(
        (&one["url"], &one["role"]),
        (&json!(alpha.url), &json!("member"))
    );
    assert_eq!(
        (&other["url"], &other["role"]),
        (&json!(beta.url), &json!("admin"))
    );
    assert_eq!(listed["orgs"].as_array().unwrap().len(), 2);
    // What an app names this computer by there, where it lets an agent of it into a chat.
    let known = |org: &OrgServer| json!(org.host_of("usr-alice"));
    assert_eq!(
        (&one["host_id"], &other["host_id"]),
        (&known(&alpha), &known(&beta))
    );
    assert!(
        !listed.to_string().contains("pod_"),
        "a sign-in is shown: {listed}"
    );

    // What holds the sign-ins is this user's alone, and neither server learns of the other.
    let folder = host.data.path().join("orgs");
    for file in [
        "memberships.json",
        "org-alpha/bundle.json",
        "org-beta/bundle.json",
    ] {
        let mode = std::fs::metadata(folder.join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
    assert!(!alpha.knows("org-beta") && !beta.knows("org-alpha"));
}

#[tokio::test]
async fn each_agent_works_under_the_policy_of_its_own_organization() {
    let host = Host::new("orgs-policies").await;
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    for org in [&alpha, &beta] {
        org.person("alice", "member");
    }
    alpha.policy(|policy| {
        policy.insert("denied_tools".into(), json!(["web_search"]));
        policy.insert(
            "org_rules".into(),
            json!([
                { "id": "tone", "text": "Answer in full sentences.", "enforcement": "instruction" },
            ]),
        );
    });
    host.joins(&alpha, "usr-alice").await;
    host.joins(&beta, "usr-alice").await;

    let app = &host.app;
    let policy = |org_id: Option<&str>| {
        let bundle = app.governing(org_id).bundle()?;
        Some((bundle.org_id, bundle.denied_tools, bundle.org_rules.len()))
    };
    let alphas = |denied: &[&str]| {
        let denied = denied.iter().map(ToString::to_string).collect();
        Some(("org-alpha".to_string(), denied, 1))
    };
    let betas = Some(("org-beta".to_string(), Vec::new(), 0));
    assert_eq!(policy(Some("org-alpha")), alphas(&["web_search"]));
    assert_eq!(policy(Some("org-beta")), betas);
    // Each agent is told whom it works for, and that one's rules; the owner's own is told nothing.
    let told = |org_id: Option<&str>| {
        app.org.told_to(&AgentRecord {
            org_id: org_id.map(str::to_string),
            ..AgentRecord::default()
        })
    };
    let (at_alpha, at_beta) = (
        told(Some("org-alpha")).unwrap(),
        told(Some("org-beta")).unwrap(),
    );
    assert!(at_alpha.contains("org-alpha") && at_alpha.contains("Answer in full sentences."));
    assert!(
        at_beta.contains("org-beta") && !at_beta.contains("full sentences"),
        "{at_beta}"
    );
    assert!(!at_alpha.contains("org-beta") && !at_beta.contains("org-alpha"));
    assert_eq!((told(None), told(Some("org-gamma"))), (None, None));
    // The owner's own agents: no policy, no tools of an organization, nothing that holds them.
    let personal = app.governing(None);
    assert!(personal.bundle().is_none() && personal.url().is_none() && !personal.mcp_active());
    assert_eq!(personal.forbids("claude"), None);
    assert!(app.governing(Some("org-alpha")).mcp_active());

    // A change of one organization's is that one's alone.
    let before = app.org.generation();
    alpha.policy(|policy| {
        policy.insert("denied_tools".into(), json!(["web_search", "shell"]));
    });
    app.org.member("org-alpha").unwrap().look_now();
    until("the new policy", async || {
        policy(Some("org-alpha")) == alphas(&["web_search", "shell"])
    })
    .await;
    assert!(app.org.generation() > before);
    assert_eq!(policy(Some("org-beta")), betas);
    assert!(app.governing(None).bundle().is_none());
}

#[tokio::test]
async fn a_policy_holds_after_a_restart_while_its_server_is_away_and_only_as_it_was_signed() {
    let host = Host::new("orgs-restart").await;
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    alpha.policy(|policy| {
        policy.insert("denied_tools".into(), json!(["web_search"]));
    });
    host.joins(&alpha, "usr-alice").await;
    alpha.away(true);

    let gateway = GatewayConfig::default();
    let again = Orgs::new();
    again.open(host.data.path()).unwrap();
    let known = || again.governing(Some("org-alpha"), own(&gateway)).bundle();
    until("the kept policy", async || known().is_some()).await;
    assert_eq!(known().unwrap().denied_tools, ["web_search"]);

    // A kept policy that somebody changed is none: the agent runs nothing until its server says.
    let copied = Scratch::new("orgs-restart-changed");
    let (from, to) = (host.data.path().join("orgs"), copied.path().join("orgs"));
    std::fs::create_dir_all(to.join("org-alpha")).unwrap();
    std::fs::copy(from.join(MEMBERSHIPS), to.join(MEMBERSHIPS)).unwrap();
    let kept = std::fs::read_to_string(from.join("org-alpha").join(policy::KEPT)).unwrap();
    assert!(kept.contains("web_search"));
    let changed = kept.replace("web_search", "nothing");
    std::fs::write(to.join("org-alpha").join(policy::KEPT), changed).unwrap();
    let changed = Orgs::new();
    changed.open(copied.path()).unwrap();
    until("the server to be asked", async || {
        changed.member("org-alpha").unwrap().trouble().is_some()
    })
    .await;
    let governing = changed.governing(Some("org-alpha"), own(&gateway));
    assert!(governing.bundle().is_none());
    let why = governing.forbids("claude").unwrap();
    assert!(why.starts_with("org_policy_unverified"), "{why}");
}

#[test]
fn a_damaged_file_of_memberships_is_set_aside_and_who_worked_for_one_waits() {
    let data = Scratch::new("orgs-damaged");
    let folder = data.path().join("orgs");
    std::fs::create_dir_all(&folder).unwrap();
    let damaged = r#"{ "orgs": { "org-alpha": { "org_id": "org-alpha", "#;
    std::fs::write(folder.join(MEMBERSHIPS), damaged).unwrap();

    let orgs = Orgs::new();
    orgs.open(data.path()).unwrap();
    assert!(orgs.members().is_empty() && !folder.join(MEMBERSHIPS).exists());
    let aside = std::fs::read_to_string(folder.join("memberships.json.unreadable"));
    assert_eq!(aside.unwrap(), damaged);
    let gateway = GatewayConfig::default();
    let governing = |org_id| orgs.governing(org_id, own(&gateway));
    let why = governing(Some("org-alpha")).unready().unwrap();
    assert_eq!(why.code, "org_not_joined");
    assert!(governing(None).unready().is_none(), "the owner's own go on");
}

#[tokio::test]
async fn whoever_calls_itself_an_organization_that_is_joined_does_not_take_its_agents() {
    let host = Host::new("orgs-taken").await;
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    alpha.person("alice", "member");
    host.joins(&alpha, "usr-alice").await;

    // The same name at another address, with another key.
    let other = OrgServer::start("org-alpha");
    let asked = json!({ "link": other.invitation("alice", &[]) });
    let (status, said) = host.asks(Method::POST, "/orgs", asked).await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("org_id_taken")),
        "{said}"
    );
    // An invitation that says it is another's than the server it leads to.
    let link = beta
        .invitation("alice", &[])
        .replace("org-beta", "org-gamma");
    let (status, said) = host
        .asks(Method::POST, "/orgs", json!({ "link": link }))
        .await;
    assert_eq!(
        (status, &said["error"]),
        (409, &json!("org_mismatch")),
        "{said}"
    );
    // Neither code was used up by it.
    for org in [&other, &beta] {
        assert_eq!(org.asked("POST", "/v1/auth/join"), 0);
    }
    assert_eq!(host.app.org.members().len(), 1);
    assert_eq!(
        host.app.org.member("org-alpha").unwrap().joined().url,
        alpha.url
    );
}

#[tokio::test]
async fn leaving_signs_this_computer_out_and_stops_the_agents_that_worked_there() {
    let host = Host::new("orgs-left").await;
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    let link = json!({ "link": alpha.invitation("alice", &[]) });
    let (status, said) = host.asks(Method::POST, "/orgs", link).await;
    assert_eq!(status, 201, "{said}");
    beta.person("alice", "member");
    host.joins(&beta, "usr-alice").await;
    let agent = host.agent("agent-alice", Some("org-alpha")).await;
    let sign_in = host
        .app
        .org
        .member("org-alpha")
        .unwrap()
        .joined()
        .host_token;
    let (status, said) = host
        .asks(Method::DELETE, "/orgs/org-alpha", Value::Null)
        .await;
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["signed_out_there"], true, "{said}");
    assert_eq!(said["agents_still_bound"], json!(["agent-alice"]));

    // The sign-in is good for nothing any more, here or there.
    let server = Server::new(&alpha.url, &sign_in);
    assert_eq!(
        server.get("/v1/me").unwrap_err().code,
        "org_sign_in_refused"
    );
    let folder = host.data.path().join("orgs");
    let kept = std::fs::read_to_string(folder.join(MEMBERSHIPS)).unwrap();
    assert!(!kept.contains("org-alpha") && kept.contains("org-beta"));
    assert!(!folder.join("org-alpha").join(policy::KEPT).exists());

    // Its agent stays its agent, and runs nothing: not under no policy, and not as the owner's.
    assert_eq!(host.record("agent-alice").org_id, agent.org_id);
    let why = host
        .app
        .governing(Some("org-alpha"))
        .forbids("claude")
        .unwrap();
    assert!(why.starts_with("org_not_joined"), "{why}");
    assert_eq!(host.app.governing(Some("org-beta")).forbids("claude"), None);
    let (status, said) = host
        .asks(Method::DELETE, "/orgs/org-alpha", Value::Null)
        .await;
    assert_eq!((status, &said["error"]), (404, &json!("org_not_joined")));

    // A server that never said which device this computer is cannot be told. It is said so.
    let (status, said) = host
        .asks(Method::DELETE, "/orgs/org-beta", Value::Null)
        .await;
    assert_eq!(
        (status, &said["signed_out_there"]),
        (200, &json!(false)),
        "{said}"
    );
    assert!(
        said["note"]
            .as_str()
            .unwrap()
            .contains("administrator of org-beta"),
        "{said}"
    );
    assert!(host.app.org.members().is_empty());
}

/// Its server may leave in the computer that a device let in when that one is signed out. Nobody is
/// told then that this computer is out.
#[tokio::test]
async fn a_computer_that_is_still_signed_in_there_says_so_once_it_has_left() {
    let host = Host::new("orgs-left-in").await;
    let alpha = OrgServer::start("org-alpha");
    let link = json!({ "link": alpha.invitation("alice", &[]) });
    let (status, said) = host.asks(Method::POST, "/orgs", link).await;
    assert_eq!(status, 201, "{said}");
    alpha.leaves_hosts_in();
    let (status, said) = host
        .asks(Method::DELETE, "/orgs/org-alpha", Value::Null)
        .await;
    assert_eq!(
        (status, &said["signed_out_there"]),
        (200, &json!(false)),
        "{said}"
    );
    let note = said["note"].as_str().unwrap();
    assert!(
        note.contains("org-alpha's server may have it still"),
        "{note}"
    );
    assert!(host.app.org.members().is_empty());
}

#[tokio::test]
async fn a_policy_ends_when_the_organization_takes_the_sign_in_back() {
    let host = Host::new("orgs-withdrawn").await;
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    host.joins(&alpha, "usr-alice").await;
    assert_eq!(
        host.app.governing(Some("org-alpha")).forbids("claude"),
        None
    );

    alpha.sign_out("usr-alice");
    host.app.org.member("org-alpha").unwrap().look_now();
    let refused = || host.app.governing(Some("org-alpha")).forbids("claude");
    until("the sign-in to be refused", async || refused().is_some()).await;
    let why = refused().unwrap();
    assert!(why.starts_with("org_policy_unverified"), "{why}");
    // After a restart too, until somebody signs in anew.
    let folder = host.data.path().join("orgs/org-alpha");
    assert!(!folder.join(policy::KEPT).exists());
    let lets_in = |orgs: &Orgs| orgs.member("org-alpha").unwrap().server().lets_in();
    let after_a_restart = || {
        let orgs = Orgs::new();
        orgs.open(host.data.path()).unwrap();
        orgs
    };
    for orgs in [&host.app.org, &after_a_restart()] {
        let why = lets_in(orgs).unwrap_err();
        assert_eq!(why.code, "org_sign_in_refused");
    }
    host.joins(&alpha, "usr-alice").await;
    for orgs in [&host.app.org, &after_a_restart()] {
        assert!(lets_in(orgs).is_ok());
    }
}

#[tokio::test]
async fn somebody_invited_from_one_computer_joins_with_the_link_alone_on_another() {
    let (host, theirs) = (
        Host::new("orgs-inviter").await,
        Host::new("orgs-invited").await,
    );
    let alpha = OrgServer::start("org-alpha");
    alpha.room("room-shared", &["usr-owner"], &[]);
    host.joins(&alpha, "usr-owner").await;
    let asked = json!({
        "email": "bob@example.test", "display_name": "bob", "room_ids": ["room-shared"],
    });
    let (status, made) = host
        .asks(Method::POST, "/orgs/org-alpha/invites", asked.clone())
        .await;
    assert_eq!(status, 201, "{made}");
    let link = json!({ "link": made["join_url"] });
    let (status, said) = theirs.asks(Method::POST, "/orgs", link.clone()).await;
    assert_eq!(status, 201, "{said}");
    assert_eq!(
        (&said["org"]["user_id"], &said["org"]["display_name"]),
        (&json!("usr-bob"), &json!("bob"))
    );
    // Good once.
    let (status, _) = theirs.asks(Method::POST, "/orgs", link).await;
    assert_eq!(status, 400);

    // A computer that signs in as a Host alone may not invite: the member has to.
    let alone = Host::new("orgs-host-alone").await;
    let token = host
        .app
        .org
        .member("org-alpha")
        .unwrap()
        .joined()
        .host_token;
    let joined = json!({ "url": alpha.url, "token": token });
    assert_eq!(alone.asks(Method::POST, "/orgs", joined).await.0, 201);
    let (status, said) = alone
        .asks(Method::POST, "/orgs/org-alpha/invites", asked)
        .await;
    assert_eq!((status, &said["error"]), (409, &json!("no_member_sign_in")));
}

#[tokio::test]
async fn an_organizations_sign_in_is_sent_to_its_own_address_alone() {
    let host = Host::new("orgs-gateway").await;
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    host.joins(&alpha, "usr-alice").await;
    let member = host.app.org.member("org-alpha").unwrap();
    // A policy that names no gateway means the organization's own server.
    let config = member.gateway();
    assert_eq!(config.base_url, alpha.url);
    assert_eq!(config.api_key(), member.joined().host_token);

    let routing = |url: &str| json!({ "gateway_url": url, "allow_raw_models": true });
    let elsewhere = OrgServer::start("org-beta");
    for (url, given) in [(&alpha.url, true), (&elsewhere.url, false)] {
        alpha.policy(|policy| {
            policy.insert("routing".into(), routing(url));
        });
        member.look_now();
        let revision = alpha.revision();
        until("the new policy", async || {
            member.state.revision() == revision
        })
        .await;
        assert_eq!(!member.gateway().api_key().is_empty(), given, "{url}");
    }
}
