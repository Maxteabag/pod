//! What a Host does for its owner as their app does, and for an administrator for the organization,
//! and that no other Host does it.
use super::by_agent::{
    goes_by_what_they_leave_to_it, of_the_organization, of_themselves, only_in_an_app, Change,
};
use super::*;

/// What only administrators read, and any personal Host of theirs, whether or not it works for them.
const ANY_HOST: [&str; 7] = [
    "/v1/audit",
    "/v1/audit/verify",
    "/v1/auth/oidc/config",
    "/v1/groups/team/routing",
    "/v1/org/attention",
    "/v1/routing/org",
    "/v1/usage/budgets",
];

/// An organization with Hosts of all kinds.
struct Hosts {
    org: Org,
    carol: Person,
    bob: Person,
    /// Works for carol, who owns the organization.
    hers: Person,
    /// Is hers, and does not work for her in person.
    beside: Person,
    /// The organization runs one for her, judy is a member, and erin was an administrator.
    others: [Person; 3],
}

impl Hosts {
    async fn new() -> Self {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let bob = org.join(&carol, "bob", json!({})).await;
        let judy = org.join(&carol, "judy", json!({})).await;
        let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
        let (hers, beside) = (org.host(&carol).await, org.host(&carol).await);
        let path = format!("/v1/me/hosts/{}", beside.device);
        let ask = org.ask("PATCH", &path, &carol);
        ask.json(json!({"for_owner":false})).await.is(200);
        let others = [
            org.managed(&carol, &carol).await,
            org.host(&judy).await,
            org.host(&erin).await,
        ];
        let path = format!("/v1/users/{}", erin.id);
        let ask = org.ask("PATCH", &path, &carol);
        ask.json(json!({"role":"member"})).await.is(200);
        Self {
            org,
            carol,
            bob,
            hers,
            beside,
            others,
        }
    }
}

#[tokio::test]
async fn an_agent_runs_the_organization_from_its_owners_own_host() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let host = org.host(&carol).await;
    let changes = of_the_organization(&org, &carol, &bob, &host).await;
    goes_by_what_they_leave_to_it(&org, &[&carol], &changes).await;
    let from = "SELECT json_group_array(DISTINCT json_extract(metadata_json, '$.by_host_id'))
                FROM audit_log WHERE json_extract(metadata_json, '$.by_agent') IS NOT NULL";
    assert_eq!(org.look(from), json!([host.device]));
    // And which one it was about.
    let about = "SELECT json_extract(metadata_json, '$.host_id') FROM audit_log
                 WHERE action = 'managed_host.delete'";
    assert_eq!(org.look(about), "managed-his");
}

#[tokio::test]
async fn no_other_host_runs_the_organization() {
    let Hosts {
        org,
        carol,
        bob,
        hers,
        beside,
        others,
    } = Hosts::new().await;
    let mut changes = of_the_organization(&org, &carol, &bob, &hers).await;
    let before = org.rows();
    for change in &mut changes {
        // Nobody says that an agent of hers does it, or the Host has no administrator.
        let mut refused = vec![change.unsaid(&org).await];
        for host in &others {
            change.by = host.clone();
            refused.push(change.because_of(&org, Some("owner")).await);
        }
        for refused in refused {
            let said = refused.is(403);
            let named = [
                "forbidden",
                "owner_required",
                "admin_required",
                "device_required",
            ];
            assert!(
                named.contains(&&*text(&said["error"])),
                "{} {said}",
                change.path
            );
        }
        change.by = beside.clone();
        let refused = change.because_of(&org, Some("owner")).await;
        refused.refused(403, "host_may_not");
    }
    let after = org.rows();
    let changed: Vec<_> = after.symmetric_difference(&before).collect();
    assert!(changed.is_empty(), "{changed:#?}");
}

/// The routes are the router's own list.
#[tokio::test]
async fn an_administrators_own_host_reads_what_only_they_read() {
    let Hosts {
        org,
        carol,
        bob,
        hers,
        beside,
        others,
    } = Hosts::new().await;
    of_the_organization(&org, &carol, &bob, &hers).await;
    let mut read = Vec::new();
    for route in org.routes() {
        let Some(path) = route.strip_prefix("GET ") else {
            continue;
        };
        let path = path.split('/').map(|part| match part {
            "{slug}" => "team",
            part if part.starts_with('{') => &*bob.id,
            part => part,
        });
        let path = path.collect::<Vec<_>>().join("/");
        let (hers_alone, all) = (org.read(&path, &carol).await, org.read(&path, &bob).await);
        if (hers_alone.status, all.status) != (200, 403) {
            continue;
        }
        org.get(&path, &hers).await;
        let any = ANY_HOST.contains(&&*path);
        let got = org.read(&path, &beside).await;
        match any {
            true => drop(got.is(200)),
            false => got.refused(403, "host_may_not"),
        }
        for host in &others {
            let status = org.read(&path, host).await.status;
            assert_eq!(status, 403, "{path}");
        }
        read.push(path);
    }
    assert!(read.len() > 15, "{read:#?}");

    // Of these everybody has a list, and an administrator a longer one. erin had that.
    for path in ["/v1/users", "/v1/approvals", "/v1/skills/proposals"] {
        let mut whole = org.get(path, &carol).await;
        if let Some(cards) = whole.get_mut("approvals").and_then(Value::as_array_mut) {
            // Whoever wrote to her front desk is answered in an app.
            cards.retain(|card| card["desk_id"].is_null());
        }
        assert_eq!(org.get(path, &hers).await, whole, "{path}");
        assert_ne!(org.get(path, &others[2]).await, whole, "{path}");
    }
}

#[tokio::test]
async fn whoever_runs_only_a_group_has_a_host_that_runs_only_that() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let dave = org.join(&carol, "dave", json!({})).await;
    for slug in ["team", "crew"] {
        let group = json!({"slug":slug,"name":slug});
        org.post("/v1/groups", &carol, group).await.is(201);
    }
    let in_team = json!({"user_id":dave.id,"is_group_admin":true});
    let in_team = org.post("/v1/groups/team/members", &carol, in_team).await;
    in_team.is(200);
    let host = org.host(&dave).await;
    for (path, status) in [
        ("/v1/groups/team/policy", 200),
        ("/v1/groups/team/routing", 200),
        ("/v1/groups/crew/policy", 403),
        ("/v1/groups/crew/routing", 403),
        ("/v1/policies/org", 403),
    ] {
        let ask = org.ask("PUT", path, &host);
        let ask = ask.header("pod-by-agent", "agent-dave");
        let done = ask.header("pod-turn", "owner").json(json!({})).await;
        assert_eq!(done.status, status, "{path} {}", done.json());
        assert_eq!(org.read(path, &host).await.status, status, "{path}");
    }
}

#[tokio::test]
async fn an_agent_changes_what_is_its_owners_from_a_host_of_theirs() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let host = org.host(&alice).await;
    let changes = of_themselves(&org, &carol, &alice, &bob, &host).await;
    goes_by_what_they_leave_to_it(&org, &[&alice], &changes).await;

    // A picture is no JSON.
    let picture = pictures::png(64, 64);
    let set = org.ask("PUT", AVATAR, &host).header("pod-turn", "other");
    let set = set
        .header("pod-by-agent", "agent-alice")
        .send(picture)
        .await;
    let set = set.is(200);
    assert!(set["avatar_url"].is_string(), "{set}");
    assert_eq!(set["host_id"], host.device);
}

#[tokio::test]
async fn a_host_lets_nobody_in_and_one_that_does_not_work_for_its_owner_changes_nothing() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let (host, beside) = (org.host(&alice).await, org.host(&alice).await);
    let path = format!("/v1/me/hosts/{}", beside.device);
    let ask = org.ask("PATCH", &path, &alice);
    ask.json(json!({"for_owner":false})).await.is(200);
    let mut stays = only_in_an_app(&org, &carol, &alice, &bob).await;
    let mut changes = of_themselves(&org, &carol, &alice, &bob, &host).await;
    let before = org.rows();
    let refused = |change: &Change, reply: Reply| {
        let error = text(&reply.is(403)["error"]);
        let named = ["person_required", "forbidden", "room_forbidden"].contains(&&*error);
        assert!(named, "{} {error}", change.path);
    };
    for change in &mut stays {
        change.by = host.clone();
        refused(change, change.because_of(&org, Some("owner")).await);
    }
    for change in &mut changes {
        refused(change, change.unsaid(&org).await);
        change.by = beside.clone();
        let refused = change.because_of(&org, Some("owner")).await;
        refused.refused(403, "host_may_not");
    }
    let after = org.rows();
    let changed: Vec<_> = after.symmetric_difference(&before).collect();
    assert!(changed.is_empty(), "{changed:#?}");

    for path in [
        DEVICES,
        "/v1/me/hosts",
        "/v1/me/transcription-consent",
        "/v1/skills/subscriptions",
    ] {
        let mut whole = org.get(path, &alice).await;
        for device in whole
            .get_mut("devices")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            // It is none of them itself.
            device["current"] = json!(false);
        }
        assert_eq!(org.get(path, &host).await, whole, "{path}");
        org.read(path, &beside).await.refused(403, "host_may_not");
    }
}

/// Without an app they could not even sign that Host out.
#[tokio::test]
async fn no_agent_on_a_host_signs_its_owner_out_of_their_last_app() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
    let phone = org.again(&carol, "erin", "erin phone", "app").await;
    org.approve(&erin, &phone).await.is(200);
    // One that waits reads nothing, and so it is no app to go on with.
    let waiting = org.again(&carol, "erin", "erin tablet", "app").await;
    let host = org.host(&erin).await;
    let by_agent = |method: &'static str, path: String| {
        let ask = org.ask(method, &path, &host).header("pod-turn", "owner");
        ask.header("pod-by-agent", "agent-erin").json(json!(null))
    };
    let device = |id: &str, more: &str| format!("/v1/devices/{id}{more}");
    let both = format!("?also={}", phone.device);
    for path in [
        device(&erin.device, &both),
        device(&erin.device, &format!("{both}&stolen=true")),
    ] {
        let refused = by_agent("DELETE", path).await;
        refused.refused(409, "last_app");
    }
    by_agent("DELETE", device(&phone.device, "")).await.is(200);
    by_agent("DELETE", device(&erin.device, ""))
        .await
        .refused(409, "last_app");
    let account = format!("/v1/users/{}", erin.id);
    let gone = org.ask("PATCH", &account, &host);
    let gone = gone.header("pod-by-agent", "agent-erin");
    let gone = gone
        .header("pod-turn", "owner")
        .json(json!({"active":false}));
    gone.await.refused(409, "last_app");
    org.read(ME, &erin).await.is(200);
    by_agent("DELETE", device(&waiting.device, ""))
        .await
        .is(200);
    // She does it herself in the app.
    let path = device(&erin.device, "");
    org.ask("DELETE", &path, &erin).send("").await.is(200);
}
