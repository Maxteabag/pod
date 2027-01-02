//! Agents whose organization this computer has left: who is told of them, and whose they become.

use axum::http::Method;
use serde_json::{Value, json};

use super::KEPT;
use crate::org::testing::{Host, OrgServer, done, settled, until};

const HERS: &str = "agent-alice";
const HERS_TOO: &str = "agent-alice-two";
const OWN: &str = "agent-own";

/// A computer that belongs to an organization, with two agents that work for it and one of its
/// owner's own.
async fn with_agents(name: &str) -> (Host, OrgServer) {
    let host = Host::new(name).await;
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    host.joins(&alpha, "usr-alice").await;
    has_agents(&host).await;
    (host, alpha)
}

async fn has_agents(host: &Host) {
    let all = [
        (HERS, Some("org-alpha")),
        (HERS_TOO, Some("org-alpha")),
        (OWN, None),
    ];
    for (session, org_id) in all {
        host.agent(session, org_id).await;
    }
}

async fn leaves(host: &Host, how: &str) -> Value {
    let path = format!("/orgs/org-alpha{how}");
    done(host.asks(Method::DELETE, &path, Value::Null).await)
}

/// What the owner is told of organizations that were left: the name of each, and its agents.
async fn told(host: &Host) -> Vec<(Value, Vec<String>)> {
    let listed = done(host.asks(Method::GET, "/orgs", Value::Null).await);
    let rows = listed["left"].as_array().unwrap().iter();
    rows.map(|row| (row["name"].clone(), names(&row["agents"])))
        .collect()
}

fn names(of: &Value) -> Vec<String> {
    let all = of.as_array().unwrap().iter();
    let mut names: Vec<_> = all.map(|one| one.as_str().unwrap().to_owned()).collect();
    names.sort();
    names
}

async fn is_taken_out(host: &Host, session: &str) {
    let to = json!({ "session": session, "org_id": null });
    let said = done(host.asks(Method::POST, "/agent-org", to).await);
    assert_eq!(said["moved"], json!([session]), "{said}");
    assert_eq!(host.record(session).org_id, None);
}

fn keeps_its_name(host: &Host) -> bool {
    let folder = host.data.path().join("orgs").join("org-alpha");
    folder.join(KEPT).exists()
}

#[tokio::test]
async fn an_organization_that_was_left_is_told_by_its_name_until_the_last_of_its_agents_is_out() {
    let (host, alpha) = with_agents("left-kept").await;
    assert_eq!(told(&host).await, []);
    let said = leaves(&host, "").await;
    assert_eq!(names(&said["agents_still_bound"]), [HERS, HERS_TOO]);
    assert_eq!(said["agents_released"], json!([]), "{said}");
    let called = json!("Organization alpha");
    let both = vec![HERS.to_owned(), HERS_TOO.to_owned()];
    assert_eq!(told(&host).await, [(called.clone(), both)]);
    // It is not among those that this computer belongs to, for an app would bring things there.
    let listed = host.agent_asks(OWN, Method::GET, "/orgs", Value::Null);
    let listed = done(listed.await);
    assert_eq!(listed["orgs"], json!([]), "{listed}");
    assert_eq!(listed["left"][0]["org_id"], "org-alpha", "{listed}");

    // Each is taken out without its server.
    settled().await;
    let asked = alpha.received().len();
    is_taken_out(&host, HERS).await;
    assert_eq!(told(&host).await, [(called, vec![HERS_TOO.to_owned()])]);
    assert!(keeps_its_name(&host));
    is_taken_out(&host, HERS_TOO).await;
    assert_eq!(told(&host).await, []);
    assert!(!keeps_its_name(&host));
    assert_eq!(alpha.received().len(), asked);
}

#[tokio::test]
async fn whoever_leaves_an_organization_may_have_its_agents_be_their_own_with_it() {
    let (host, _alpha) = with_agents("left-released").await;
    // A helper goes with the one that made it.
    let helper = json!({
        "name": "agent-helper", "backend": "claude", "role": "helper", "parent": HERS,
    });
    let helper = done(host.agent_asks(HERS, Method::POST, "/agents", helper).await);
    let helper = helper["session"].as_str().unwrap().to_owned();
    let said = leaves(&host, "?agents=release").await;
    let all = [HERS, HERS_TOO, &helper];
    assert_eq!(
        names(&said["agents_released"]),
        names(&json!(all)),
        "{said}"
    );
    assert_eq!(said["agents_still_bound"], json!([]), "{said}");
    assert!(said["asked"].is_null(), "{said}");
    for session in all {
        assert_eq!(host.record(session).org_id, None);
    }
    assert_eq!(told(&host).await, []);
    assert!(!keeps_its_name(&host));
}

/// It is its owner's to decide, and whose the agents there are then with it.
#[tokio::test]
async fn an_agent_that_would_leave_one_of_its_own_accord_asks_its_owner() {
    let host = Host::new("left-asked").await;
    let alpha = OrgServer::start("org-alpha");
    // A computer that joined with an invitation has a sign-in of its own, and ends it there.
    let link = json!({ "link": alpha.invitation("alice", &[]) });
    done(host.asks(Method::POST, "/orgs", link).await);
    has_agents(&host).await;
    let line = ["org", "leave", "--org", "org-alpha", "--agents", "release"];
    let card = async |choice: &str| {
        let said = host.admin(OWN, &line).await;
        assert_eq!(said.exit, 0, "{said:?}");
        assert!(said.out["asked"]["decision_id"].is_string(), "{said:?}");
        assert!(host.app.org.knows("org-alpha"));
        let mut cards = crate::library::decisions_of(&host.app, OWN);
        cards.retain(|card| card["decision"]["status"] == "pending");
        assert_eq!(cards.len(), 1, "{cards:?}");
        let card = cards.remove(0);
        let id = card["decision"]["decision_id"].as_str().unwrap();
        let path = format!("/decisions/{id}/resolve");
        let answer = json!({ "choice": choice, "expected_revision": 1 });
        done(host.asks(Method::POST, &path, answer).await);
        card
    };
    let asked = card("rejected").await;
    assert_eq!(asked["title"], "Leave Organization alpha?");
    let beside = asked["decision"]["context"].as_str().unwrap();
    assert!(beside.contains("become your own"), "{beside}");
    settled().await;
    assert!(host.app.org.knows("org-alpha"));
    assert_eq!(host.record(HERS).org_id.as_deref(), Some("org-alpha"));

    card("accepted").await;
    until("it to be left", async || !host.app.org.knows("org-alpha")).await;
    until("both to be her own", async || {
        let is_hers = |session| host.record(session).org_id.is_none();
        is_hers(HERS) && is_hers(HERS_TOO)
    })
    .await;
    assert_eq!(told(&host).await, []);
    // Its server was told who did that, and on whose word.
    let gone = alpha.received().into_iter();
    let gone = gone.filter(|it| it.method == "DELETE" && it.path.starts_with("/v1/devices/"));
    let by: Vec<_> = gone.map(|it| (it.agent, it.turn)).collect();
    assert_eq!(by, [(Some(OWN.to_owned()), Some("owner".to_owned()))]);
}

/// An organization may have been left before that was kept.
#[tokio::test]
async fn one_whose_name_is_not_known_any_more_is_told_without_one() {
    let (host, _alpha) = with_agents("left-nameless").await;
    leaves(&host, "?agents=keep").await;
    let folder = host.data.path().join("orgs").join("org-alpha");
    std::fs::remove_file(folder.join(KEPT)).unwrap();
    let both = vec![HERS.to_owned(), HERS_TOO.to_owned()];
    assert_eq!(told(&host).await, [(Value::Null, both)]);
}

#[tokio::test]
async fn one_that_is_joined_again_is_left_no_more() {
    let (host, alpha) = with_agents("left-and-back").await;
    leaves(&host, "").await;
    assert!(keeps_its_name(&host));
    let back = host.joins(&alpha, "usr-alice").await;
    assert_eq!(names(&back["agents"]), [HERS, HERS_TOO]);
    assert_eq!(told(&host).await, []);
    assert!(!keeps_its_name(&host));
}

#[tokio::test]
async fn nothing_is_left_where_what_becomes_of_its_agents_is_said_in_other_words() {
    let (host, _alpha) = with_agents("left-in-other-words").await;
    let path = "/orgs/org-alpha?agents=all";
    let (status, said) = host.asks(Method::DELETE, path, Value::Null).await;
    assert_eq!(
        (status, &said["error"]),
        (400, &json!("invalid_request")),
        "{said}"
    );
    assert_eq!(host.app.org.members().len(), 1);
}
