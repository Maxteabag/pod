//! Scripted organization endpoints. Each response requires exactly one authenticated request.
use clarp_core::org_client::console::{Change, Enforcement, Invite, Target, share_link};
use clarp_core::org_client::{OrgApiBuilder, parse_org_join_link};
use clarp_net::org::{OrgHttpClient, PolicySaveError};
use clarp_net::org_console::{Failure, Revocation};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[test]
fn legacy_link_preserves_join_destination() {
    let join =
        parse_org_join_link("clarp://org-join?org_id=a&code=a%2Bb&url=https%3A%2F%2Forg.test%2Fp");
    assert_eq!(join.code, "a+b");
    assert_eq!(join.server_url.as_deref(), Some("https://org.test/p"));
}

type Exchange = (&'static str, Value, u16, Value);

async fn fixture(script: Vec<Exchange>) -> (OrgHttpClient, tokio::task::JoinHandle<()>) {
    revision_fixture(script, None).await
}

async fn revision_fixture(
    script: Vec<Exchange>,
    etag: Option<&'static str>,
) -> (OrgHttpClient, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = OrgHttpClient::new(
        format!("http://{}/prefix/", listener.local_addr().unwrap()),
        "test-session",
    );
    let server = tokio::spawn(async move {
        for (route, request, status, response) in script {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(
                line,
                format!("{} HTTP/1.1\r\n", route.replace(" /", " /prefix/"))
            );
            let mut size = 0;
            let mut auth = Vec::new();
            let mut conditions = Vec::new();
            loop {
                line.clear();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.trim().split_once(':').unwrap();
                match name.to_lowercase().as_str() {
                    "content-length" => size = value.trim().parse().unwrap(),
                    "authorization" => auth.push(value.trim().to_owned()),
                    "if-match" => conditions.push(value.trim().to_owned()),
                    _ => {}
                }
            }
            assert_eq!(auth, ["Bearer test-session"]);
            if matches!(
                route,
                "PUT /v1/usage/budgets" | "PUT /v1/policies/org" | "PUT /v1/groups/sales/policy"
            ) {
                assert_eq!(conditions, etag.into_iter().collect::<Vec<_>>());
            } else if route.contains("/v1/org/compliance/") && !route.starts_with("GET ") {
                assert_eq!(conditions, ["\"v1\""]);
            } else {
                assert!(conditions.is_empty());
            }
            let mut body = vec![0; size];
            stream.read_exact(&mut body).await.unwrap();
            let actual = if size == 0 {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            };
            assert_eq!(actual, request);
            let data = if status == 204 {
                String::new()
            } else {
                response.to_string()
            };
            let tag = etag.map_or_else(String::new, |tag| format!("ETag: {tag}\r\n"));
            let reply = format!(
                "HTTP/1.1 {status} test\r\n{tag}Connection: close\r\nContent-Length: {}\r\n\r\n{data}",
                data.len()
            );
            stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (client, server)
}

#[tokio::test]
async fn directory_still_reads_only_legacy_fields() {
    let (client, server) = fixture(vec![(
        "GET /v1/users",
        Value::Null,
        200,
        json!({"users":[{"id":"u","display_name":"Sky","role":"member"}]}),
    )])
    .await;
    let users = client.list_users().await.unwrap();
    assert_eq!(users[0].id, "u");
    assert!(users[0].active);
    server.await.unwrap();
}

#[tokio::test]
async fn members_and_invitations() {
    let user = json!({"id":"u","email":"u@example.test","display_name":"Sky","role":"member",
        "active":false,"created_at":1,"groups":["tools"],"managed_host_id":"h","managed_host_name":"Blue"});
    let invitation =
        json!({"email":"u@example.test","display_name":"Sky","role":"member","groups":["tools"]});
    let (client, server) = fixture(vec![
        ("GET /v1/users", Value::Null, 200, json!({"users":[user]})),
        ("POST /v1/invites", invitation, 201, json!({"invite_id":"i","code":"a+b&c","join_url":"pod://org-join?org_id=a&code=x&url=https://wrong.test&url=bad"})),
        ("GET /v1/invites", Value::Null, 200, json!({"invites":[{"id":"i","status":"pending","expires_at":99,
            "email":"u@example.test","display_name":"Sky","role":"member","groups":["tools"]}]})),
        ("DELETE /v1/invites/i%2Ftest", Value::Null, 204, Value::Null),
        ("PATCH /v1/users/u", json!({"active":false}), 200, json!({"user":user})),
        ("PATCH /v1/users/u", json!({"role":"member"}), 200, json!({"user":user})),
    ]).await;
    let members = client.members().await.unwrap();
    assert!(!members[0].active);
    assert_eq!(members[0].host_name.as_deref(), Some("Blue"));
    let mut invite = Invite {
        email: "u@example.test".into(),
        name: "Sky".into(),
        role: "org_owner".into(),
        groups: vec!["tools".into()],
        rooms: vec![],
    };
    assert!(matches!(
        client.invite(&invite, "a").await,
        Err(Failure::Invalid)
    ));
    assert!(
        client
            .create_invite(&invite.email, &invite.name, "org_owner", &[], &[], 3600)
            .await
            .is_err()
    );
    invite.role = "member".into();
    let created = client.invite(&invite, "a").await.unwrap();
    assert_eq!(created.join_url.matches("url=").count(), 1);
    let parsed = parse_org_join_link(&created.join_url);
    assert_eq!(parsed.code, "a+b&c");
    assert!(parsed.server_url.unwrap().ends_with("/prefix"));
    assert_eq!(client.invitations().await.unwrap()[0].expires_at, 99);
    client.revoke_invitation("i/test").await.unwrap();
    assert!(
        !client
            .change_member("u", Change::Active(false))
            .await
            .unwrap()
            .active
    );
    client
        .change_member("u", Change::Role("member".into()))
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn group_choices_use_scoped_directory_slugs_and_tolerate_older_servers() {
    let get = "GET /v1/groups";
    let directory = json!({"org_id":"a", "revision":4, "groups":[
        {"name":"Future projects","slug":"upcoming","data_classification":"internal"},
        {"name":"","slug":"design lab"}
    ]});
    let (client, server) = fixture(vec![
        (get, Value::Null, 200, directory),
        (get, Value::Null, 200, json!({"org_id":"a","groups":[]})),
        (get, Value::Null, 404, json!({})),
        (get, Value::Null, 405, json!({})),
    ])
    .await;
    for absent in ["", "   "] {
        assert!(matches!(
            client.group_directory(absent).await,
            Err(Failure::Invalid)
        ));
    }
    let directory = client.group_directory("a").await.unwrap();
    assert_eq!(directory.slugs, ["upcoming", "design lab"]);
    // A group without a name keeps its slug.
    assert_eq!(
        directory.names.into_iter().collect::<Vec<_>>(),
        [("upcoming".to_owned(), "Future projects".to_owned())]
    );
    for _ in 0..3 {
        assert!(client.group_directory("a").await.unwrap().slugs.is_empty());
    }
    server.await.unwrap();
}

#[tokio::test]
async fn directory_denial_and_invalid_responses_are_not_legacy_results() {
    let get = "GET /v1/groups";
    let (client, server) = fixture(vec![
        (get, Value::Null, 401, json!({})),
        (get, Value::Null, 403, json!({})),
        (
            get,
            Value::Null,
            200,
            json!({"org_id":"other","groups":[{"slug":"wrong"}]}),
        ),
        (get, Value::Null, 503, json!({})),
        (get, Value::Null, 200, json!({"org_id":"a","groups":null})),
        (
            get,
            Value::Null,
            200,
            json!({"org_id":"a","error":"unavailable","groups":[]}),
        ),
        (
            get,
            Value::Null,
            200,
            json!({"org_id":"a","groups":[{"slug":"good"},{"slug":" "}]}),
        ),
    ])
    .await;
    for failure in [
        Failure::Denied,
        Failure::Denied,
        Failure::Denied,
        Failure::Unavailable,
        Failure::Invalid,
        Failure::Invalid,
        Failure::Invalid,
    ] {
        assert_eq!(client.group_directory("a").await.unwrap_err(), failure);
    }
    server.await.unwrap();
}

/// The member themselves has lost nothing then, and is told why.
#[tokio::test]
async fn an_agent_that_is_turned_away_is_no_lost_right() {
    let no = |code: &str, ask_owner: bool| json!({"error": code, "message": "its owner has to ask for this", "ask_owner": ask_owner});
    let (patch, role) = ("PATCH /v1/users/u", json!({"role":"org_admin"}));
    let (client, server) = fixture(vec![
        (patch, role.clone(), 403, no("agents_may_not", true)),
        (patch, role.clone(), 403, no("agents_may_not", false)),
        (patch, role.clone(), 403, no("host_may_not", false)),
        (patch, role, 403, json!({"error":"forbidden"})),
    ])
    .await;
    let agents = |why: &str| Failure::Agents(why.to_owned());
    for failure in [
        agents("Your agent has to ask you first."),
        agents("You don’t let your agents do this."),
        agents("The agents on this computer don’t act for you."),
        Failure::Denied,
    ] {
        let change = Change::Role("org_admin".into());
        assert_eq!(client.change_member("u", change).await.unwrap_err(), failure);
    }
    server.await.unwrap();
}

#[tokio::test]
async fn first_cap_preserves_the_directory_revision_and_reports_conflict() {
    let tag = r#""a-5""#;
    let (client, server) = revision_fixture(
        vec![
            (
                "GET /v1/groups",
                Value::Null,
                200,
                json!({"org_id":"a","groups":[{"slug":"upcoming"}]}),
            ),
            (
                "PUT /v1/usage/budgets",
                json!({"group_slug":"upcoming","monthly_usd":12.0,"enforcement":"soft"}),
                412,
                json!({"error":"stale_revision"}),
            ),
        ],
        Some(tag),
    )
    .await;
    let directory = client.group_directory("a").await.unwrap();
    assert_eq!(directory.etag.as_deref(), Some(tag));
    let target = Target::Group(directory.slugs[0].clone());
    let result = client
        .put_budget_if_current(&target, 12., Enforcement::Soft, directory.etag.as_deref())
        .await;
    assert!(matches!(result, Err(Failure::BudgetConflict)));
    server.await.unwrap();
}

#[tokio::test]
async fn budgets_are_single_target_and_zero_is_real() {
    let budget = json!({"user_id":null,"group_slug":"tools","monthly_usd":0,"spent_usd":1.5,"enforcement":"hard","exceeded":true});
    let rows: Vec<_> = ["llm","live_voice","tts","stt"].map(|service| json!({
        "service":service,"user_id":"u","group_slug":null,"input_units":5000000000_i64,"output_units":2,
        "cached_units":1,"cost_usd":0.005,"cost_nok":0.05})).into();
    let (client, server) = fixture(vec![
        ("GET /v1/usage/summary?window=30d", Value::Null, 200, json!({"rows":rows})),
        ("GET /v1/usage/budgets", Value::Null, 200, json!({"budgets":[budget]})),
        ("PUT /v1/usage/budgets", json!({"group_slug":"tools","monthly_usd":0.0,"enforcement":"hard"}), 200, json!({"budget":budget})),
        ("PUT /v1/usage/budgets", json!({"user_id":"u","monthly_usd":3.5,"enforcement":"soft"}), 200,
            json!({"budget":{"user_id":"u","group_slug":null,"monthly_usd":3.5,"spent_usd":0,"enforcement":"soft","exceeded":false}})),
        ("GET /v1/usage/budgets", Value::Null, 403, json!({"error":"forbidden"})),
        ("GET /v1/users", Value::Null, 401, json!({})),
        ("GET /v1/usage/budgets", Value::Null, 200, json!({"budgets":[{"user_id":"u","group_slug":"tools"}]})),
    ]).await;
    let usage = client.usage().await.unwrap();
    assert_eq!(usage.len(), 4);
    assert_eq!(usage[1].input, 5000000000);
    assert!(client.budgets().await.unwrap()[0].exceeded);
    let group = Target::Group("tools".into());
    for invalid in [f64::NAN, -1.0, f64::INFINITY] {
        assert_eq!(
            client
                .put_budget(&group, invalid, Enforcement::Hard)
                .await
                .unwrap_err(),
            Failure::Invalid
        );
    }
    let saved = client
        .put_budget(&group, 0., Enforcement::Hard)
        .await
        .unwrap();
    assert_eq!(saved.monthly, 0.);
    client
        .put_budget(&Target::User("u".into()), 3.5, Enforcement::Soft)
        .await
        .unwrap();
    assert_eq!(client.budgets().await.unwrap_err(), Failure::Denied);
    assert_eq!(client.members().await.unwrap_err(), Failure::Denied);
    assert_eq!(client.budgets().await.unwrap_err(), Failure::Invalid);
    server.await.unwrap();
}

#[test]
fn link_does_not_copy_server_credentials_and_round_trips_a_prefix() {
    for base in [
        "https://user:password@org.test",
        "https://org.test/?token=fixture",
        "file:///tmp",
        "https://org.test/#detail",
        "",
    ] {
        assert!(share_link(base, "team", "code").is_none());
    }
    let url = share_link("https://org.test/prefix%20a/", "a&b", "once #2").unwrap();
    let join = parse_org_join_link(&url);
    assert_eq!(join.org_id.as_deref(), Some("a&b"));
    assert_eq!(join.code, "once #2");
    assert_eq!(
        join.server_url.as_deref(),
        Some("https://org.test/prefix%20a")
    );
}

#[test]
fn invalid_requests_never_leave_the_client() {
    let api = OrgApiBuilder::new("https://org.test", " ");
    assert!(
        api.console_request("GET", "/v1/users", None, None)
            .is_none()
    );
    let api = OrgApiBuilder::new("https://org.test", "test");
    for segment in ["", ".", ".."] {
        assert!(
            api.console_request("DELETE", "/v1/invites", Some(segment), None)
                .is_none()
        );
    }
    assert!(
        Target::Group(String::new())
            .body(5., Enforcement::Soft)
            .is_none()
    );
    assert!(Change::Role("unknown".into()).body().is_none());
}

#[tokio::test]
async fn offboard_posts_empty_object_to_one_encoded_user_and_checks_status() {
    let (client, server) = fixture(vec![
        (
            "POST /v1/users/a%2Fb/offboard",
            json!({}),
            200,
            json!({"extra": "ignored"}),
        ),
        ("POST /v1/users/u/offboard", json!({}), 403, json!({})),
        (
            "POST /v1/users/u/offboard",
            json!({}),
            409,
            json!({"error":"last_owner"}),
        ),
    ])
    .await;
    for id in ["", ".", ".."] {
        assert_eq!(client.offboard_member(id).await, Err(Failure::Invalid));
    }
    client.offboard_member("a/b").await.unwrap();
    assert_eq!(client.offboard_member("u").await, Err(Failure::Denied));
    assert_eq!(client.offboard_member("u").await, Err(Failure::Unavailable));
    server.await.unwrap();
}

#[tokio::test]
async fn disable_and_offboard_report_pending_stops_from_the_same_authenticated_write() {
    for (action, path, body) in [
        (
            Revocation::Disable,
            "PATCH /v1/users/a%2Fb",
            json!({"active":false}),
        ),
        (
            Revocation::Offboard,
            "POST /v1/users/a%2Fb/offboard",
            json!({}),
        ),
    ] {
        // The receipt need not repeat all the fields required to draw a directory row.
        let user = json!({"id":"a/b", "active":false});
        let response = |pending| {
            json!({
                "ok": true,
                "user": user,
                "counts": {"devices":1,"tokens":2,"hosts":3},
                "pending_stops": pending
            })
        };
        let (client, server) = fixture(vec![
            (path, body.clone(), 200, response(2)),
            (path, body.clone(), 200, response(0)),
            (path, body.clone(), 200, json!({"user":user})),
            (path, body.clone(), 200, json!({"ok":true})),
            (path, body, 403, json!({"pending_stops":1})),
        ])
        .await;
        for expected in [Some(2), Some(0), None, None] {
            let receipt = client.revoke_member_access("a/b", action).await.unwrap();
            assert_eq!(receipt.pending_stops, expected);
        }
        assert_eq!(
            client
                .revoke_member_access("a/b", action)
                .await
                .unwrap_err(),
            Failure::Denied
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn only_a_legacy_offboard_can_return_an_empty_success_object() {
    let (client, server) = fixture(vec![
        ("POST /v1/users/u/offboard", json!({}), 200, json!({})),
        ("PATCH /v1/users/u", json!({"active":false}), 200, json!({})),
    ])
    .await;
    client.offboard_member("u").await.unwrap();
    assert_eq!(
        client
            .revoke_member_access("u", Revocation::Disable)
            .await
            .unwrap_err(),
        Failure::Invalid
    );
    server.await.unwrap();
}

#[tokio::test]
async fn contradictory_revocation_receipts_never_confirm_access_ended() {
    for response in [
        json!({"ok":false,"pending_stops":1}),
        json!({"error":"last_owner"}),
        json!({"user":{"id":"other","active":false},"pending_stops":1}),
        json!({"user":{"id":"u","active":true},"pending_stops":1}),
        json!({"ok":true,"pending_stops":-1}),
        json!({"ok":true,"pending_stops":"1"}),
    ] {
        let (client, server) = fixture(vec![
            (
                "POST /v1/users/u/offboard",
                json!({}),
                200,
                response.clone(),
            ),
            ("PATCH /v1/users/u", json!({"active":false}), 200, response),
        ])
        .await;
        for action in [Revocation::Offboard, Revocation::Disable] {
            assert_eq!(
                client.revoke_member_access("u", action).await.unwrap_err(),
                Failure::Invalid
            );
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn managed_host_waits_only_for_an_explicit_pending_assignment() {
    let route = "POST /v1/me/host";
    let (client, server) = fixture(vec![
        (route, json!({}), 503, json!({"error":"host_preparing"})),
        (
            route,
            json!({}),
            200,
            json!({"host_name":"Workspace",
            "host_url":"https://desktop.example.test", "session_token":"new-owner"}),
        ),
    ])
    .await;
    let host = client.provision_my_host().await.unwrap();
    assert_eq!(host.host_name, "Workspace");
    assert_eq!(host.session_token, "new-owner");
    server.await.unwrap();

    for (status, code) in [(503, "outage"), (403, "host_preparing")] {
        let (client, server) =
            fixture(vec![(route, json!({}), status, json!({"error":code}))]).await;
        let error = client.provision_my_host().await.unwrap_err().sentence();
        assert!(
            error.ends_with('.') && !error.contains(code) && !error.contains(&status.to_string()),
            "{error}"
        );
        server.await.unwrap();
    }
}

/// Whoever has to be let in first is told so, by servers of any age, and not
/// that their role is too small.
#[tokio::test]
async fn a_device_that_waits_to_be_let_in_gets_no_computer_yet() {
    for message in [
        "this Host reads direct messages: allow this device on one that you already use",
        "Allow this device on one that you already use.",
    ] {
        let refusal = json!({"error": "device_not_approved", "message": message});
        let (client, server) = fixture(vec![("POST /v1/me/host", json!({}), 403, refusal)]).await;
        let failure = client.provision_my_host().await.unwrap_err();
        assert!(failure.is("device_not_approved"), "{failure:?}");
        assert_eq!(failure.sentence(), "Allow this computer on a device you already use.");
        server.await.unwrap();
    }
}

#[tokio::test]
async fn current_policy_write_is_guarded_and_registry_denial_is_preserved() {
    use clarp_core::org_client::OrgPolicyInput;
    let saved = OrgPolicyInput {
        require_local_stt: true,
        ..Default::default()
    };
    let body = OrgApiBuilder::new("https://org.test", "test")
        .set_org_policy(&saved)
        .body
        .unwrap();
    let (client, server) = revision_fixture(
        vec![
            (
                "PUT /v1/policies/org",
                body,
                412,
                json!({"error":"stale_revision"}),
            ),
            (
                "GET /v1/managed-hosts",
                Value::Null,
                200,
                json!({"hosts":[{"id":"my-host"}]}),
            ),
            ("GET /v1/managed-hosts", Value::Null, 403, json!({})),
        ],
        Some("\"team-5\""),
    )
    .await;
    let client = client.for_editor("\"team-5\"");
    assert!(client.set_org_policy(&saved).await.is_err());
    assert_eq!(
        client.console_managed_hosts().await.unwrap()[0].id,
        "my-host"
    );
    assert_eq!(
        client.console_managed_hosts().await.unwrap_err(),
        Failure::Denied
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_policy_save_sends_back_what_was_stored() {
    use clarp_core::org_client::{OrgPolicyRule, PolicyGap};
    let route = "GET /v1/groups/sales/policy";
    let rule = |id: &str| json!({"id":id,"text":"Ask","enforcement":"deny"});
    let policy = json!({"rules":[rule("mail")],"skills":["rfp"],"denied_tools":["shell"],
        "denied_domains":["bad.example"],"data_classification":"internal","require_local_stt":true});
    let reply = json!({"group_slug":"sales","data_classification":"internal","policy":policy,"policy_revision":4});
    let mut sent = policy.clone();
    sent["rules"] = json!([rule("mail"), rule("new")]);
    let mut other = reply.clone();
    other["policy"]["denied_tools"] = json!([]);
    let saved = json!({"ok":true,"policy_revision":5});
    let put = "PUT /v1/groups/sales/policy";
    let (client, server) = revision_fixture(
        vec![
            (route, Value::Null, 200, reply.clone()),
            // Saved: read again, then written over that revision.
            (route, Value::Null, 200, reply.clone()),
            (put, sent.clone(), 200, saved),
            // Someone else saved before the form did.
            (route, Value::Null, 200, other),
            // Someone else saved between the read and the write.
            (route, Value::Null, 200, reply.clone()),
            (put, sent, 412, json!({"error":"stale_revision"})),
            // Unreadable policies are neither shown as empty nor replaced.
            (route, Value::Null, 200, json!({})),
            (route, Value::Null, 403, json!({"error":"forbidden"})),
        ],
        Some("\"team-5\""),
    )
    .await;
    let from = client.stored_policy(Some("sales")).await.unwrap();
    assert_eq!(
        (from.gap, from.etag.as_deref()),
        (PolicyGap::None, Some("\"team-5\""))
    );
    let mut draft = from.draft();
    draft.new_rule = Some(OrgPolicyRule {
        id: "new".into(),
        text: "Ask".into(),
        enforcement: "deny".into(),
        group_slug: None,
    });
    // An older revision from another read must not be the one that is sent.
    let editor = client.clone().for_editor("\"team-1\"");
    let save = || editor.clone().save_policy(Some("sales"), &from, &draft);
    assert_eq!(save().await, Ok(5));
    assert_eq!(save().await, Err(PolicySaveError::Changed));
    assert_eq!(save().await, Err(PolicySaveError::Changed));
    assert!(matches!(save().await, Err(PolicySaveError::Failed(_))));
    assert!(client.stored_policy(Some("sales")).await.is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn an_older_server_fills_the_policy_form_from_the_bundle() {
    use clarp_core::org_client::PolicyGap;
    let bundle = |tools: Value| {
        json!({"org_id":"team","revision":3,"groups":["sales"],"effective_classification":"internal",
            "require_local_stt":false,"org_rules":[{"id":"mail","text":"Ask","enforcement":"deny"}],
            "group_rules":[],"denied_tools":tools,"denied_domains":[]})
    };
    let read = ("GET /v1/policies/org", Value::Null, 405, Value::Null);
    let sent = json!({"rules":[{"id":"mail","text":"Ask","enforcement":"deny"}],"denied_tools":["shell"],
        "denied_domains":[],"data_classification":"internal","require_local_stt":true});
    let (client, server) = revision_fixture(
        vec![
            read.clone(),
            ("GET /v1/bundle", Value::Null, 200, bundle(json!(["shell"]))),
            read.clone(),
            ("GET /v1/bundle", Value::Null, 200, bundle(json!(["shell"]))),
            (
                "PUT /v1/policies/org",
                sent,
                200,
                json!({"ok":true,"policy_revision":4}),
            ),
            read,
            (
                "GET /v1/bundle",
                Value::Null,
                200,
                bundle(json!(["shell", "mail"])),
            ),
        ],
        Some("\"team-5\""),
    )
    .await;
    let from = client.stored_policy(None).await.unwrap();
    assert_eq!(
        (from.gap, from.etag.as_deref()),
        (PolicyGap::OwnGroups, None)
    );
    let mut draft = from.draft();
    draft.require_local_stt = true;
    // The bundle's tag is not a revision; the console's own guards the write.
    let editor = client.for_editor("\"team-5\"");
    assert_eq!(editor.clone().save_policy(None, &from, &draft).await, Ok(4));
    assert_eq!(
        editor.save_policy(None, &from, &draft).await,
        Err(PolicySaveError::Changed)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn editor_readback_requires_the_actual_tool_lists_and_honors_access_loss() {
    let route = "GET /v1/mcp/servers";
    let (client, server) = fixture(vec![
        (route, Value::Null, 200, json!({"servers":[{"id":"api.v2","allowed_tools":["publish"],"requires_approval_tools":["publish","archive"]}]})),
        (route, Value::Null, 200, json!({"servers":[{"id":"api.v2","allowed_tools":[]}]})),
        (route, Value::Null, 200, json!({"servers":[{"id":"api.v2","allowed_tools":[],"requires_approval_tools":[false]}]})),
        (route, Value::Null, 403, json!({})),
    ]).await;
    let rows = client.compliance_servers().await.unwrap();
    assert_eq!(rows[0].requires_approval_tools, ["publish", "archive"]);
    for expected in [Failure::Invalid, Failure::Invalid, Failure::Denied] {
        assert_eq!(client.compliance_servers().await.unwrap_err(), expected);
    }
    server.await.unwrap();
}

#[tokio::test]
async fn compliance_writes_use_the_displayed_revision_and_read_back_without_replaying() {
    use clarp_net::org_console::ChangeResult;
    let posture = json!({
        "org_id":"team", "as_of_ms":1000, "etag":"\"v1\"",
        "profile":{"frameworks":["gdpr"],"custom_rules":{"one":true}},
        "diagnostics":[
            {"setting_key":"policy","status":"warning","control_type":"technical","severity":"medium",
             "current_value":[1],"required_value":[2],"violated_frameworks":["gdpr"],"clauses":["A"],
             "remediation_action":{"method":"POST","path":"/v1/org/compliance/remediate","body":{"setting_key":"policy"}}},
            {"setting_key":"training","status":"attestation_required","control_type":"organizational",
             "severity":"medium","current_value":null,"required_value":true,"violated_frameworks":[],"clauses":[],"remediation_action":null}
        ]
    });
    let mut latest = posture.clone();
    latest["etag"] = json!("\"v2\"");
    latest["as_of_ms"] = json!(2000);
    let receipt = json!({"ok":true,"org_id":"team","etag":"\"v2\""});
    latest["profile"]["frameworks"] = json!(["iso_27001"]);
    let mut reviewed = latest.clone();
    reviewed["diagnostics"][1]["status"] = json!("compliant");
    reviewed["diagnostics"][1]["current_value"] =
        json!({"owner":"Lee","reviewed_at_ms":100,"expires_at_ms":9000});
    let get = "GET /v1/org/compliance/posture";
    let (client, server) = fixture(vec![
        (get,Value::Null,200,posture),
        ("PUT /v1/org/compliance/frameworks",json!({"frameworks":["iso_27001"]}),200,receipt.clone()),
        (get,Value::Null,200,latest.clone()),
        ("POST /v1/org/compliance/attestations",json!({"setting_key":"training","owner":"Lee","reviewed_at_ms":100,"expires_at_ms":9000}),201,receipt.clone()),
        (get,Value::Null,200,reviewed),
        ("POST /v1/org/compliance/remediate",json!({"setting_key":"policy"}),200,receipt),
        (get,Value::Null,200,latest.clone()),
        ("POST /v1/org/compliance/remediate",json!({"setting_key":"policy"}),412,json!({})),
        (get,Value::Null,200,latest),
        (get,Value::Null,403,json!({})),
        ("POST /v1/org/compliance/remediate",json!({"setting_key":"policy"}),403,json!({"error":"agents_may_not","ask_owner":true})),
    ]).await;
    let (p, result) = client.compliance("team", None).await.unwrap();
    assert_eq!(result, ChangeResult::Read);
    for (write, expected) in [
        (p.set_frameworks(&["iso_27001"]), ChangeResult::Saved),
        (p.attest("training", "Lee", 100, 9000), ChangeResult::Saved),
        (p.remediate("policy"), ChangeResult::Unconfirmed),
        (p.remediate("policy"), ChangeResult::Conflict),
    ] {
        let (fresh, result) = client
            .compliance("team", Some(write.unwrap()))
            .await
            .unwrap();
        assert_eq!(result, expected);
        assert_eq!(fresh.as_of_ms, 2000);
    }
    assert_eq!(
        client.compliance("team", None).await.unwrap_err(),
        Failure::Denied
    );
    let asked = client.compliance("team", p.remediate("policy")).await;
    assert_eq!(
        asked.unwrap_err(),
        Failure::Agents("Your agent has to ask you first.".into())
    );
    server.await.unwrap();
}

#[tokio::test]
async fn workspace_progress_waits_for_matching_host_response() {
    let id = "11111111111111111111111111111111";
    let status = "GET /v1/hosts/me/buffered-sends/11111111111111111111111111111111";
    let (client, server) = fixture(vec![
        ("POST /v1/hosts/me/wake-intent", json!({"host_id":"assigned"}), 200, json!({"status":"waking"})),
        ("POST /v1/hosts/me/buffered-sends", json!({"host_id":"assigned","session":"chat","text":"test","client_msg_id":"stable"}),
          202, json!({"id":id,"status":"buffered_at_edge"})),
        (status, Value::Null, 503, json!({})),
        (status, Value::Null, 200, json!({"id":id,"status":"dispatched"})),
        (status, Value::Null, 200, json!({"id":id,"status":"delivered","host_response":{"ok":true,"session":"chat","queued":true}})),
    ]).await;
    client.wake_intent("assigned").await.unwrap();
    let mut stages = Vec::new();
    let receipt = client
        .buffered_send(
            "assigned",
            json!({"session":"chat","text":"test","client_msg_id":"stable"}),
            |stage| stages.push(stage),
        )
        .await
        .unwrap();
    assert_eq!(stages, ["buffered_at_edge", "dispatched"]);
    assert_eq!(receipt["queued"], true);
    server.await.unwrap();
}

#[tokio::test]
async fn a_revoked_or_unconfirmed_workspace_turn_is_never_delivered() {
    for result in [
        json!({"status":"revoked"}),
        json!({"status":"failed"}),
        json!({"status":"delivered"}),
        json!({"status":"delivered","host_response":{"ok":true,"session":"other"}}),
    ] {
        let mut response = result;
        response["id"] = json!("11111111111111111111111111111111");
        let (client, server) = fixture(vec![(
            "POST /v1/hosts/me/buffered-sends",
            json!({"host_id":"assigned","session":"chat"}),
            200,
            response,
        )])
        .await;
        assert!(
            client
                .buffered_send("assigned", json!({"session":"chat"}), |_| panic!())
                .await
                .is_err()
        );
        server.await.unwrap();
    }
}
