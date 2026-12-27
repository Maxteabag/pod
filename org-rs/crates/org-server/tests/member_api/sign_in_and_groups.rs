use super::*;
use org_core::sha256_hex;

const HOUR: i64 = 60 * 60 * 1000;

async fn group(s: &Server, scim: &str, name: &str, status: u16) -> Value {
    let body = json!({"displayName": name});
    s.expect(Method::POST, "/scim/v2/Groups", scim, body, status)
        .await
}

#[tokio::test]
async fn groups_without_ascii_letters_do_not_become_one() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let scim = s.scim(&owner).await;
    let one = group(&s, &scim, "\u{7ba1}\u{7406}", 201).await;
    let other = group(&s, &scim, "\u{55b6}\u{696d}", 201).await;
    assert_ne!(one["slug"], other["slug"]);
    group(&s, &scim, "\u{7ba1}\u{7406}", 409).await;

    // One made before under the slug they all shared is still that group.
    s.sql("INSERT INTO groups (id,slug,name,data_classification,policy_json,created_at) VALUES ('grp_old','group','\u{4eba}\u{4e8b}','internal','{}',1)");
    group(&s, &scim, "\u{4eba}\u{4e8b}", 409).await;
}

#[tokio::test]
async fn groups_told_apart_only_by_punctuation_do_not_share_access() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (member, token) = s.account("member", Role::Member);
    let scim = s.scim(&owner).await;
    let mut slugs = Vec::new();
    for name in ["C++", "C#", "C"] {
        let made = group(&s, &scim, name, 201).await;
        slugs.push(made["slug"].as_str().unwrap().to_string());
        // The same name again is the same group, however it is written.
        group(&s, &scim, &format!(" {} ", name.to_lowercase()), 409).await;
    }
    assert!(slugs[0] != slugs[1] && slugs[1] != slugs[2] && slugs[0] != slugs[2]);
    assert_eq!(slugs[2], "c");

    // What is shared with the one group does not reach a member of the other.
    s.sql(&format!(
        "INSERT INTO group_members(group_id,user_id)
             SELECT id, '{member}' FROM groups WHERE name = 'C#';
         INSERT INTO mcp_servers(id,name,transport,scope,policy,created_at) VALUES
             ('plus','Plus','streamable_http','group:{}','approved',1),
             ('sharp','Sharp','streamable_http','group:{}','approved',2);",
        slugs[0], slugs[1]
    ));
    let seen = s
        .expect(Method::GET, "/v1/mcp/servers", &token, Value::Null, 200)
        .await;
    let ids: Vec<_> = seen["servers"].as_array().unwrap().iter().collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0]["id"], "sharp");
}

#[tokio::test]
async fn a_slug_the_provider_chooses_is_kept() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let scim = s.scim(&owner).await;
    let create = |body: Value, status| {
        let (s, scim) = (&s, &scim);
        async move {
            s.expect(Method::POST, "/scim/v2/Groups", scim, body, status)
                .await
        }
    };
    let made = create(json!({"displayName": "C++", "slug": "cpp"}), 201).await;
    assert_eq!(made["slug"], "cpp");
    create(json!({"displayName": "Other", "slug": "cpp"}), 409).await;
    create(json!({"displayName": "C++"}), 409).await;
}

#[tokio::test]
async fn a_provider_that_removes_the_members_is_not_told_so_in_vain() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (a, _) = s.account("a", Role::Member);
    let (b, _) = s.account("b", Role::Member);
    let (c, _) = s.account("c", Role::Member);
    let scim = s.scim(&owner).await;
    let members: Vec<Value> = [&a, &b, &c].iter().map(|id| json!({"value": id})).collect();
    let made = s
        .expect(
            Method::POST,
            "/scim/v2/Groups",
            &scim,
            json!({"displayName": "Team", "members": members}),
            201,
        )
        .await;
    let path = format!("/scim/v2/Groups/{}", made["id"].as_str().unwrap());
    let patch = |op: Value, status: u16| {
        let (s, path, scim) = (&s, &path, &scim);
        async move {
            let body = json!({"Operations": [op]});
            let group = s.expect(Method::PATCH, path, scim, body, status).await;
            group["members"].as_array().map_or(0, Vec::len)
        }
    };

    // Which members cannot be told: refused, and nobody is removed.
    patch(json!({"op": "remove", "path": "members[value eq x]"}), 400).await;
    patch(json!({"op": "remove"}), 400).await;
    assert_eq!(s.count("SELECT count(*) FROM group_members"), 3);
    // What is not kept of a group cannot be removed from it.
    assert_eq!(
        patch(json!({"op": "remove", "path": "externalId"}), 200).await,
        3
    );

    let listed = json!({"op": "Remove", "path": "members", "value": [{"value": a}]});
    assert_eq!(patch(listed, 200).await, 2);
    let nested = json!({"op": "remove", "value": {"members": [{"value": b}]}});
    assert_eq!(patch(nested, 200).await, 1);
    assert_eq!(
        patch(json!({"op": "remove", "path": "members"}), 200).await,
        0
    );
    assert_eq!(s.count("SELECT count(*) FROM group_members"), 0);
}

#[tokio::test]
async fn an_expired_device_code_gives_up_its_token_and_is_forgotten() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let start = json!({"host_name": "test"});
    let start = || {
        s.expect(
            Method::POST,
            "/v1/auth/device/start",
            "",
            start.clone(),
            200,
        )
    };
    let first = start().await;
    let approve = json!({"user_code": first["user_code"]});
    s.expect(
        Method::POST,
        "/v1/auth/device/approve",
        &owner,
        approve,
        200,
    )
    .await;
    let held = "SELECT count(*) FROM device_auth_sessions WHERE host_token IS NOT NULL";
    start().await;
    assert_eq!(s.count(held), 1, "a code still good keeps its token");

    let poll = json!({"device_code": first["device_code"]});
    let age = |ms: i64| {
        s.sql(&format!(
            "UPDATE device_auth_sessions SET expires_at = unixepoch('subsec') * 1000 - {ms}
             WHERE status = 'approved'"
        ));
    };
    age(1000);
    start().await;
    assert_eq!(s.count(held), 0);
    s.expect(Method::POST, "/v1/auth/device/poll", "", poll.clone(), 410)
        .await;
    age(2 * HOUR);
    start().await;
    s.expect(Method::POST, "/v1/auth/device/poll", "", poll, 404)
        .await;
}

#[tokio::test]
async fn sign_ins_never_finished_are_forgotten() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let config = json!({
        "enabled": true, "issuer_url": "https://login.example.test", "client_id": "pod",
        "jwks_uri": "https://login.example.test/keys",
        "authorization_endpoint": "https://login.example.test/authorize",
        "token_endpoint": "https://login.example.test/token"
    });
    s.expect(Method::PUT, "/v1/auth/oidc/config", &owner, config, 200)
        .await;
    let start = json!({
        "redirect_uri": "http://127.0.0.1:1/callback", "device_name": "test",
        "code_challenge": sha256_hex(b"verifier"), "code_challenge_method": "S256"
    });
    let begin = || s.expect(Method::POST, "/v1/auth/oidc/start", "", start.clone(), 200);
    begin().await;
    s.sql(&format!(
        "UPDATE oidc_states SET expires_at = expires_at - {}",
        2 * HOUR
    ));
    begin().await;
    assert_eq!(s.count("SELECT count(*) FROM oidc_states"), 1);
    assert_eq!(s.count("SELECT count(*) FROM login_starts"), 1);
}

#[tokio::test]
async fn a_skill_renamed_to_one_that_exists_is_a_conflict() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let mut ids = Vec::new();
    for name in ["one", "two"] {
        let content = format!("# {name}");
        let skill = json!({
            "name": name, "version": "1.0.0", "scope": "org", "content": content,
            "sha256": sha256_hex(content.as_bytes())
        });
        let made = s
            .expect(Method::POST, "/v1/skills", &owner, skill, 201)
            .await;
        ids.push(made["id"].as_str().unwrap().to_string());
    }
    let path = format!("/v1/skills/{}", ids[1]);
    let rename = |name: &str| json!({"name": name});
    let refused = s
        .expect(Method::PUT, &path, &owner, rename("one"), 409)
        .await;
    assert_eq!(refused["error"], "skill_exists");
    s.expect(Method::PUT, &path, &owner, rename("three"), 200)
        .await;
}
