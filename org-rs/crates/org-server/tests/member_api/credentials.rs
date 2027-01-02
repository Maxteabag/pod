//! What a Host's token may not do for its administrator, and how credentials end.
use super::management::authorize_host;
use super::*;

const DAY: i64 = 24 * 60 * 60 * 1000;

#[tokio::test]
async fn a_host_token_cannot_govern_for_the_administrator_who_approved_it() {
    let s = Server::memory().await;
    let (owner_id, owner) = s.account("owner", Role::OrgOwner);
    let group = json!({"slug": "ops", "name": "Ops"});
    s.expect(Method::POST, "/v1/groups", &owner, group, 201)
        .await;
    let (group_admin_id, group_admin) = s.account("maintainer", Role::GroupAdmin);
    s.sql(&format!(
        "INSERT INTO group_members(group_id,user_id,is_group_admin)
             SELECT id, '{group_admin_id}', 1 FROM groups;
         INSERT INTO mcp_servers(id,name,transport,scope,policy,created_at)
             VALUES ('crm','CRM','streamable_http','group:ops','approved',1);
         INSERT INTO mcp_approvals(id,server_id,tool_name,arguments_json,requested_by_user_id,
                 status,expires_at,created_at)
             VALUES ('apr_1','crm','send','{{}}','{owner_id}','pending',{0},1),
                    ('apr_2','crm','send','{{}}','{owner_id}','pending',{0},1);",
        i64::MAX
    ));
    let (host, _) = authorize_host(&s, &owner).await;
    let (group_host, _) = authorize_host(&s, &group_admin).await;

    let budget = json!({"group_slug": "ops", "monthly_usd": 5, "enforcement": "hard"});
    let org_wide = [
        (Method::PUT, "/v1/policies/org", json!({})),
        (Method::PUT, "/v1/routing/org", json!({})),
        (Method::PUT, "/v1/usage/budgets", budget),
    ];
    let of_the_group = |approval: &'static str| {
        [
            (Method::PUT, "/v1/groups/ops/policy", json!({})),
            (Method::PUT, "/v1/groups/ops/routing", json!({})),
            (Method::POST, approval, json!({"decision": "approved"})),
        ]
    };
    let (first, second) = ("/v1/approvals/apr_1/resolve", "/v1/approvals/apr_2/resolve");
    let stored = "SELECT revision FROM control_generation";
    let before = s.count(stored);
    for (method, path, body) in org_wide.iter().cloned().chain(of_the_group(first)) {
        s.expect(method, path, &host, body, 403).await;
    }
    for (method, path, body) in of_the_group(second) {
        s.expect(method, path, &group_host, body, 403).await;
    }
    assert_eq!(s.count(stored), before);
    let pending = "SELECT count(*) FROM mcp_approvals WHERE status = 'pending'";
    assert_eq!(s.count(pending), 2);

    // The Host still reads what it works by, and the person who signed in decides.
    for path in ["/v1/bundle", "/v1/routing/org", "/v1/usage/budgets"] {
        s.expect(Method::GET, path, &host, Value::Null, 200).await;
    }
    for (method, path, body) in org_wide.into_iter().chain(of_the_group(first)) {
        s.expect(method, path, &owner, body, 200).await;
    }
    for (method, path, body) in of_the_group(second) {
        s.expect(method, path, &group_admin, body, 200).await;
    }
    assert_eq!(s.count(pending), 0);
    s.audit();
}

/// An old phone is given away, and the computers that were approved on it go on. One that somebody
/// else has takes them along.
#[tokio::test]
async fn only_a_stolen_device_takes_along_the_hosts_it_approved() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, colleague) = s.account("colleague", Role::Member);
    let mut join = join_body(&s.invite(&owner, "member", "member", &[]).await);
    join["device_kind"] = json!("app");
    let phone = s.expect(Method::POST, "/v1/auth/join", "", join, 200).await;
    let other = s.invite(&owner, "member", "member", &[]).await;
    let other = s.join(&other, 200).await;
    let kept = other["access_token"].as_str().unwrap().to_string();
    let device = format!("/v1/devices/{}", phone["device_id"].as_str().unwrap());
    let (of_kept, _) = authorize_host(&s, &kept).await;
    let (of_phone, _) = authorize_host(&s, phone["access_token"].as_str().unwrap()).await;
    let (of_colleague, _) = authorize_host(&s, &colleague).await;
    let bundle = |token: &str, status: u16| {
        let (s, token) = (&s, token.to_string());
        async move {
            s.expect(Method::GET, "/v1/bundle", &token, Value::Null, status)
                .await;
        }
    };
    let ended = s
        .expect(Method::DELETE, &device, &owner, Value::Null, 200)
        .await;
    assert_eq!(ended["revoked_host_ids"], json!([]));
    bundle(&of_phone, 200).await;
    // That it was stolen may turn out later.
    let stolen = format!("{device}?stolen=true");
    let steal = || s.expect(Method::DELETE, &stolen, &owner, Value::Null, 200);
    let ended = steal().await;
    assert_eq!(ended["revoked_host_ids"].as_array().unwrap().len(), 1);
    bundle(&of_phone, 401).await;
    bundle(&of_kept, 200).await;
    bundle(&of_colleague, 200).await;

    // Which device approved a Host was not always recorded. Nobody ends such a one by the way.
    s.sql("UPDATE tokens SET approved_by_device_id = 'unknown' WHERE kind = 'host'");
    let ended = steal().await;
    assert_eq!(ended["revoked_host_ids"], json!([]));
    bundle(&of_kept, 200).await;
    s.expect(Method::GET, "/v1/me", &kept, Value::Null, 200)
        .await;
    s.audit();
}

async fn runner(s: &Server, owner: &str, body: Value) -> (String, Value) {
    let made = s
        .expect(Method::POST, "/v1/runners", owner, body, 201)
        .await;
    let enroll = json!({"enrollment_token": made["enrollment_token"]});
    (made["runner_id"].as_str().unwrap().to_string(), enroll)
}

async fn status(s: &Server, owner: &str, id: &str) -> Value {
    find(&s.list("runners", owner).await, &json!(id))["status"].clone()
}

#[tokio::test]
async fn an_enrollment_token_ends_by_itself() {
    const ENROLL: &str = "/v1/runners/enroll";
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let now = org_core::now_ms();
    let plain = json!({"name": "build"});
    let made = s
        .expect(Method::POST, "/v1/runners", &owner, plain, 201)
        .await;
    let expires_at = made["expires_at"].as_i64().unwrap();
    assert!((now + DAY..now + DAY + 60_000).contains(&expires_at));
    for ttl in [0, -1, 31 * 24 * 3600, i64::MAX] {
        let body = json!({"name": "build", "ttl_seconds": ttl});
        s.expect(Method::POST, "/v1/runners", &owner, body, 400)
            .await;
    }

    let (late, token) = runner(&s, &owner, json!({"name": "late", "ttl_seconds": 60})).await;
    let (prompt, other) = runner(&s, &owner, json!({"name": "prompt", "ttl_seconds": 60})).await;
    assert_eq!(status(&s, &owner, &late).await, "pending");
    s.expect(Method::POST, ENROLL, "", other, 200).await;
    s.sql("UPDATE runners SET enrollment_expires_at = unixepoch() * 1000 - 1000");
    let refused = s.expect(Method::POST, ENROLL, "", token, 410).await;
    assert_eq!(refused["error"], "enrollment_token_expired");
    assert_eq!(status(&s, &owner, &late).await, "expired");
    // It is the token that expires, not a runner that used it.
    assert_eq!(status(&s, &owner, &prompt).await, "enrolled");
    assert_eq!(
        s.count("SELECT count(*) FROM tokens WHERE kind = 'runner'"),
        1
    );
    s.audit();
}

#[tokio::test]
async fn a_revoked_runner_is_out_whether_it_enrolled_or_not() {
    const ENROLL: &str = "/v1/runners/enroll";
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, member) = s.account("member", Role::Member);
    let (host, _) = authorize_host(&s, &owner).await;
    let (id, token) = runner(&s, &owner, json!({"name": "one", "groups": ["ops"]})).await;
    let (waiting, unused) = runner(&s, &owner, json!({"name": "two"})).await;
    let (_, third) = runner(&s, &owner, json!({"name": "three"})).await;
    let mut access = Vec::new();
    for body in [token.clone(), third] {
        let enrolled = s.expect(Method::POST, ENROLL, "", body, 200).await;
        access.push(enrolled["host_token"].as_str().unwrap().to_string());
    }
    s.sql(&format!(
        "INSERT INTO mcp_servers(id,name,transport,scope,policy,created_at)
             VALUES ('crm','CRM','streamable_http','org','approved',1);
         INSERT INTO mcp_approvals(id,server_id,tool_name,arguments_json,requested_by_user_id,
                 status,expires_at,created_at)
             VALUES ('apr_1','crm','send','{{}}','runner:{id}','pending',{},1);",
        i64::MAX
    ));

    let path = |id: &str| format!("/v1/runners/{id}");
    // The Host of the owner works for them, so it reads the list. By itself it ends nothing.
    for (token, reads) in [(&member, 403), (&host, 200), (&access[0], 403)] {
        s.expect(Method::DELETE, &path(&id), token, Value::Null, 403)
            .await;
        s.expect(Method::GET, "/v1/runners", token, Value::Null, reads)
            .await;
    }
    s.expect(Method::GET, "/v1/bundle", &access[0], Value::Null, 200)
        .await;
    for id in [&id, &waiting] {
        s.expect(Method::DELETE, &path(id), &owner, Value::Null, 200)
            .await;
        assert_eq!(status(&s, &owner, id).await, "revoked");
    }
    s.expect(Method::DELETE, &path("run_x"), &owner, Value::Null, 404)
        .await;
    for (token, code) in access.iter().zip([401, 200]) {
        s.expect(Method::GET, "/v1/bundle", token, Value::Null, code)
            .await;
    }
    for body in [token, unused] {
        s.expect(Method::POST, ENROLL, "", body, 401).await;
    }
    let expired = "SELECT count(*) FROM mcp_approvals WHERE status = 'expired'";
    assert_eq!(s.count(expired), 1);
    s.audit();
}
