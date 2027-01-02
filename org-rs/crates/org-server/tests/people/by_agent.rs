//! What an agent changes in the app of its owner, and what it leaves to them.
use super::*;

const CONSENT: &str = "/v1/me/transcription-consent";

/// What goes by another word than `decide`.
const BY: [(&str, &str); 16] = [
    ("POST /v1/artifacts/{id}/copies", "share"),
    ("POST /v1/rooms/{id}/calls", "call"),
    ("POST /v1/calls/{id}/answer", "call"),
    ("POST /v1/calls/{id}/cancel", "call"),
    ("POST /v1/calls/{id}/decline", "call"),
    ("POST /v1/calls/{id}/end", "call"),
    ("POST /v1/calls/{id}/join", "call"),
    ("DELETE /v1/calls/{id}/recording", "call"),
    ("PUT /v1/calls/{id}/transcript", "call"),
    ("DELETE /v1/calls/{id}/transcript", "call"),
    ("POST /v1/rooms/{id}/agents", "seat"),
    ("POST /v1/rooms/{id}/agents/request", "seat"),
    ("DELETE /v1/rooms/{id}/agents/{seat}", "seat"),
    ("POST /v1/rooms/{id}/agents/{seat}/answer", "seat"),
    ("POST /v1/rooms/{id}/agents/{seat}/move", "seat"),
    ("POST /v1/rooms/{id}/agents/{seat}/working", "seat"),
];

/// What changes something and no owner is asked about it in front of the route, and why.
const FREE: [(&str, &str); 10] = [
    (
        "POST /v1/rooms/{id}/messages",
        "the request says whose words they are, and then the route asks: `dms/for_owner.rs`",
    ),
    (
        "POST /v1/artifacts",
        "the request says whom it is for, and then the route asks: `shared_artifacts/by_agent.rs`",
    ),
    ("PUT /v1/artifacts/{id}/sharing", "the same"),
    (
        "POST /v1/media",
        "nobody sees a file before a message or an artifact names it",
    ),
    ("POST /v1/media/uploads", "the same"),
    ("PUT /v1/media/uploads/{id}", "the same"),
    ("DELETE /v1/media/uploads/{id}", "the same"),
    (
        "POST /v1/rooms/{id}/stop",
        "it keeps agents from going on, and lets nobody do more",
    ),
    (
        "POST /v1/calls/{id}/sign",
        "the app says what it shows, whoever uses it",
    ),
    ("POST /v1/auth/refresh", "the app stays signed in"),
];

/// Every route is here by the router's own list, so that a new one is asked about as well: under
/// `decide`, until it says above what it goes by, or why nobody asks.
#[tokio::test]
async fn whatever_an_agent_changes_in_an_app_its_owner_is_asked_about() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    // A computer may be signed in as a device as well.
    let dave = org.join(&carol, "dave", json!({"role":"org_admin"})).await;
    let computer = org.as_host(&dave).await;
    let routes = org.routes();
    let named = BY.iter().chain(&FREE).map(|(route, _)| *route);
    let gone: Vec<_> = named.filter(|route| !routes.contains(*route)).collect();
    assert!(gone.is_empty(), "there is no {gone:#?}");
    for route in &routes {
        let (method, path) = route.split_once(' ').unwrap();
        let path = path.split('/').map(|part| match part.starts_with('{') {
            true => "none",
            false => part,
        });
        let path = path.collect::<Vec<_>>().join("/");
        let by = BY.iter().find(|(named, _)| named == route);
        let is_free = method == "GET" || FREE.iter().any(|(named, _)| named == route);
        let expected = (!is_free).then(|| by.map_or("decide", |(_, act)| act));
        for from in [&carol, &computer] {
            // It does not say what made it do this.
            let ask = org.ask(method, &path, from);
            let ask = ask.header("pod-by-agent", "agent-carol");
            let said = ask.json(json!({})).await;
            let is_refused = said.json()["error"] == "agents_may_not";
            let asked = is_refused.then(|| {
                let said = said.is(403);
                assert_eq!(said["ask_owner"], true, "{route}");
                text(&said["act"])
            });
            assert_eq!(asked.as_deref(), expected, "{route}");
        }
    }
}

/// What an app asks for, and whether it waits for the member's own word: it lets somebody get at
/// what is theirs, or is their yes to something.
struct Change {
    opens: bool,
    by: Person,
    method: &'static str,
    path: String,
    body: Value,
}

impl Change {
    /// The same request, made by an agent because of this. `None`: it does not say of what.
    async fn because_of(&self, org: &Org, turn: Option<&str>) -> Reply {
        let mut ask = org.ask(self.method, &self.path, &self.by);
        ask = ask.header("pod-by-agent", "agent-alice");
        if let Some(turn) = turn {
            ask = ask.header("pod-turn", turn);
        }
        if self.path == ME {
            let tag = org.read(ME, &self.by).await.header("etag").to_string();
            ask = ask.header("if-match", &tag);
        }
        ask.json(self.body.clone()).await
    }

    /// Whether the owner is asked about it, after this refusal.
    #[track_caller]
    fn refused(&self, reply: &Reply, word: &str) -> bool {
        let said = reply.json();
        let got = (reply.status, &said["error"], &said["act"], &said["setting"]);
        let (error, act, word) = (json!("agents_may_not"), json!("decide"), json!(word));
        let expected = (403, &error, &act, &word);
        assert_eq!(got, expected, "{} {}", self.method, self.path);
        said["ask_owner"].as_bool().expect("whether to ask")
    }
}

/// A code that this device shows, with which another one has asked to be let in.
async fn asked_for(org: &Org, by: &Person) -> String {
    let code = org.post(codes::CODES, by, json!({})).await.is(201);
    let asks = json!({"code":code["code"],"device_name":"next","device_kind":"app"});
    let nobody = Person::nobody();
    org.post("/v1/auth/device/join", &nobody, asks)
        .await
        .is(202);
    format!("{}/{}/answer", codes::CODES, text(&code["code_id"]))
}

/// The code of a computer that wants to work for somebody.
async fn computer(org: &Org) -> Value {
    let start = json!({"host_name":"next","mode":"personal"});
    let nobody = Person::nobody();
    let start = org.post("/v1/auth/device/start", &nobody, start).await;
    start.is(200)["user_code"].clone()
}

/// What agents ask carol for: one of hers, another one, and whoever wrote to her front desk.
fn cards(org: &Org, carol: &Person) {
    org.sql(&format!(
        "INSERT INTO mcp_servers(id,name,transport,scope,policy,created_at)
             VALUES ('crm','CRM','streamable_http','org','approved',1);
         INSERT INTO mcp_approvals(id,server_id,tool_name,arguments_json,requested_by_user_id,
                                   agent_id,status,expires_at,created_at)
             VALUES ('apr_own','crm','send','{{}}','{0}','agent-alice','pending',{1},1),
                    ('apr_other','crm','send','{{}}','{0}','agent-two','pending',{1},1),
                    ('apr_no','crm','send','{{}}','{0}','agent-two','pending',{1},1);
         INSERT INTO groups(id,slug,name,created_at) VALUES ('grp','ops','Ops',1);
         INSERT INTO group_members(group_id,user_id) VALUES ('grp','{0}');
         INSERT INTO front_desks(id,group_id,owner_user_id,accepted) VALUES ('desk','grp','{0}',1);
         INSERT INTO desk_approvals(id,desk_id,group_id,requester_id,question,created_at)
             VALUES ('desk_apr_1','desk','grp','{0}','May I?',1);",
        carol.id,
        i64::MAX
    ));
}

/// Everything that only a person changes, each with an example. They go in this order.
async fn changes(org: &Org, carol: &Person, alice: &Person, bob: &Person) -> Vec<Change> {
    let desktop = org.second(carol, alice, "alice").await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    let old = org.again(carol, "alice", "alice old phone", "app").await;
    let (host, spare) = (org.host(alice).await, org.host(alice).await);
    let (host, spare) = [host, spare]
        .map(|one| format!("/v1/me/hosts/{}", one.device))
        .into();
    let (yes, no) = (asked_for(org, alice).await, asked_for(org, &desktop).await);
    let chat = json!({"user_id":bob.id});
    let chat = org.post("/v1/dms", alice, chat).await.is(201);
    let chat = format!("/v1/rooms/{}", text(&chat["room_id"]));
    let managed = |id: &str, of: Value| {
        let url = format!("https://{id}.example.test");
        json!({"id":id,"user_id":of,"host_name":id,"host_url":url})
    };
    let hers = managed("managed-hers", json!(alice.id));
    org.post("/v1/managed-hosts", carol, hers).await.is(201);
    let settings = settings::SETTINGS.to_string();
    let text_version = org.get(CONSENT, alice).await["current_text_version"].clone();
    let change = |opens, method, path: String, body| Change {
        opens,
        by: alice.clone(),
        method,
        path,
        body,
    };
    let approve = format!("{DEVICES}/{}/approve", waiting.device);
    let mut changes = vec![
        change(true, "POST", approve, json!({})),
        change(true, "POST", yes, json!({"let_in":true})),
        change(true, "POST", codes::CODES.to_string(), json!({})),
        change(
            true,
            "POST",
            "/v1/auth/device/approve".to_string(),
            json!({"user_code":computer(org).await}),
        ),
        change(true, "POST", "/v1/me/host".to_string(), json!({})),
        change(true, "PATCH", host.clone(), json!({"for_owner":true})),
        change(
            true,
            "PATCH",
            settings.clone(),
            json!({"agents_may":{"write":"always"}}),
        ),
        change(
            true,
            "PATCH",
            settings.clone(),
            json!({"agents_read_chats":"all"}),
        ),
        change(
            true,
            "PATCH",
            settings.clone(),
            json!({"new_devices":"open"}),
        ),
        change(false, "PATCH", settings, json!({"before_sharing":"keep"})),
        change(false, "PATCH", host, json!({"for_owner":false})),
        change(false, "DELETE", spare, json!(null)),
        change(
            false,
            "DELETE",
            format!("/v1/devices/{}", old.device),
            json!(null),
        ),
        change(false, "PATCH", ME.to_string(), json!({"bio":"Away today"})),
        change(false, "DELETE", AVATAR.to_string(), json!(null)),
        change(
            false,
            "PATCH",
            format!("{chat}/settings"),
            json!({"notify":"none"}),
        ),
        change(
            true,
            "PATCH",
            format!("{chat}/settings"),
            json!({"transcribe":"always"}),
        ),
        change(
            true,
            "PATCH",
            format!("{chat}/settings"),
            json!({"transcribe":"default"}),
        ),
        change(
            false,
            "PATCH",
            format!("{chat}/settings"),
            json!({"transcribe":"never"}),
        ),
        change(false, "PATCH", chat, json!({"max_hops":1})),
        change(
            true,
            "PUT",
            CONSENT.to_string(),
            json!({"answer":"always","text_version":text_version}),
        ),
        change(
            false,
            "PUT",
            CONSENT.to_string(),
            json!({"answer":"off","text_version":text_version}),
        ),
    ];
    changes.push(Change {
        by: desktop,
        ..change(false, "POST", no, json!({"let_in":false}))
    });
    // And what somebody decides for the organization. Some of it gives somebody a way in, or more
    // to say there.
    cards(org, carol);
    let team = json!({"slug":"team","name":"Team"});
    org.post("/v1/groups", carol, team).await.is(201);
    let dave = org.join(carol, "dave", json!({"role":"group_admin"}));
    let (dave, frank) = (dave.await, org.join(carol, "frank", json!({})).await);
    for left in [&dave, &frank] {
        org.offboard(carol, left).await;
    }
    let in_team = "/v1/groups/team/members";
    let user = |who: &Person| format!("/v1/users/{}", who.id);
    let card = |id: &str| format!("/v1/approvals/{id}/resolve");
    let named = |name: &str| json!({"email":format!("{name}@example.test"),"display_name":name});
    let admin = |name: &str, role: &str| {
        let mut body = named(name);
        body["role"] = json!(role);
        body
    };
    let login = json!({"enabled":false,"issuer_url":"","client_id":"","jwks_uri":"",
        "authorization_endpoint":"","token_endpoint":""});
    let skill = json!({"consent":true,"scope":"org","name":"release-check","version":"1.0.0",
        "content":"Check the release log."});
    let skill = org.post("/v1/skills/proposals", bob, skill).await.is(201);
    let skill = format!("/v1/skills/proposals/{}/approve", text(&skill["id"]));
    let policy = json!({"rules":[],"data_classification":"internal"});
    for (opens, method, path, body) in [
        (false, "POST", "/v1/invites", named("erin")),
        (true, "POST", "/v1/invites", named("bob")),
        (true, "POST", "/v1/invites", admin("grace", "org_admin")),
        (true, "POST", "/v1/invites", admin("heidi", "group_admin")),
        (true, "PATCH", &user(bob), json!({"role":"group_admin"})),
        (true, "PATCH", &user(bob), json!({"role":"org_admin"})),
        (false, "PATCH", &user(bob), json!({"role":"member"})),
        (true, "PATCH", &user(&dave), json!({"active":true})),
        (false, "PATCH", &user(&frank), json!({"active":true})),
        (
            true,
            "POST",
            "/v1/managed-hosts",
            managed("managed-his", json!(bob.id)),
        ),
        (
            true,
            "POST",
            "/v1/managed-hosts",
            managed("managed-shared", json!(null)),
        ),
        (false, "POST", in_team, json!({"user_id":bob.id})),
        (
            true,
            "POST",
            in_team,
            json!({"user_id":bob.id,"is_group_admin":true}),
        ),
        (false, "PUT", "/v1/policies/org", policy),
        (true, "POST", "/v1/auth/scim/token", json!({})),
        (true, "PUT", "/v1/auth/oidc/config", login),
        (
            true,
            "POST",
            "/v1/runners",
            json!({"name":"machine","groups":[]}),
        ),
        (true, "POST", &skill, json!({})),
        (
            true,
            "POST",
            &card("apr_own"),
            json!({"decision":"approved"}),
        ),
        (
            true,
            "POST",
            &card("apr_other"),
            json!({"decision":"approved"}),
        ),
        (
            true,
            "POST",
            &card("desk_apr_1"),
            json!({"decision":"approved"}),
        ),
        (
            false,
            "POST",
            &card("apr_no"),
            json!({"decision":"rejected"}),
        ),
    ] {
        changes.push(Change {
            by: carol.clone(),
            ..change(opens, method, path.to_string(), body)
        });
    }
    changes.extend(for_everybody(org, carol).await);
    changes
}

/// What an administrator changes for everybody from a Host of theirs as well.
async fn for_everybody(org: &Org, carol: &Person) -> Vec<Change> {
    let host = org.host(carol).await;
    let skill = |name: &str| json!({"name":name,"scope":"org","content":"Check the log."});
    let old = org.post("/v1/skills", carol, skill("old")).await.is(201);
    let old = format!("/v1/skills/{}", text(&old["id"]));
    let server =
        json!({"id":"notes","name":"Notes","scope":"org","url":"https://notes.example.test"});
    let report = include_str!("../member_api/fixtures/team-report.json");
    let report: Value = serde_json::from_str(report).unwrap();
    let (servers, types) = ("/v1/mcp/servers", "/v1/org/artifact-types");
    let changes = [
        ("POST", "/v1/skills".to_string(), skill("new")),
        ("PUT", old.clone(), json!({"enabled":false})),
        ("DELETE", old, json!(null)),
        ("POST", servers.to_string(), server),
        ("PUT", format!("{servers}/notes"), json!({"enabled":false})),
        ("DELETE", format!("{servers}/notes"), json!(null)),
        ("PUT", format!("{types}/team-report"), report.clone()),
        ("DELETE", format!("{types}/team-report"), json!(null)),
        ("PUT", types.to_string(), report),
        (
            "DELETE",
            format!("{types}?type_id=team-report"),
            json!(null),
        ),
    ];
    let changes = changes.map(|(method, path, body)| Change {
        opens: false,
        by: host.clone(),
        method,
        path,
        body,
    });
    changes.into()
}

#[tokio::test]
async fn an_agent_changes_what_only_its_owner_decides_as_far_as_they_let_it() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let changes = changes(&org, &carol, &alice, &bob).await;
    let before = org.rows();
    for change in &changes {
        // Somebody else's words led to it, or nobody says what did.
        for turn in [Some("person"), None] {
            let refused = change.because_of(&org, turn).await;
            assert!(change.refused(&refused, "always"));
        }
        if change.opens {
            let refused = change.because_of(&org, Some("other")).await;
            assert!(change.refused(&refused, "always"));
        }
    }
    let after = org.rows();
    let changed: Vec<_> = after.symmetric_difference(&before).collect();
    assert!(changed.is_empty(), "{changed:#?}");

    for who in [&alice, &carol] {
        let never = json!({"agents_may":{"decide":"never"}});
        settings::decide(&org, who, never).await.is(200);
    }
    for change in &changes {
        let refused = change.because_of(&org, Some("owner")).await;
        assert!(!change.refused(&refused, "never"));
    }

    for who in [&alice, &carol] {
        let always = json!({"agents_may":{"decide":"always"}});
        settings::decide(&org, who, always).await.is(200);
    }
    let last = org.look("SELECT max(seq) FROM audit_log");
    for change in &changes {
        let turn = if change.opens { "owner" } else { "other" };
        let done = change.because_of(&org, Some(turn)).await;
        let (path, said) = (&change.path, done.json());
        assert!(done.status < 300, "{} {path}: {said}", change.method);
    }
    // Whatever the log says of all this names the agent.
    let log = |by: &str| {
        org.look(&format!(
            "SELECT json_group_array(action) FROM audit_log
             WHERE seq > {last} AND json_extract(metadata_json, '$.by_agent') {by} 'agent-alice'"
        ))
    };
    assert_eq!(log("IS NOT"), json!([]));
    assert!(log("IS").as_array().unwrap().len() > 15, "{}", log("IS"));
}

/// Nobody is left on another device who could let this one in.
#[tokio::test]
async fn an_agent_begins_anew_on_a_device_only_if_its_owner_says_so() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let first = org.join(&carol, "alice", json!({})).await;
    let alice = org.again(&carol, "alice", "alice desktop", "app").await;
    let path = format!("/v1/devices/{}", first.device);
    org.ask("DELETE", &path, &alice).send("").await.is(200);
    let fresh = Change {
        opens: true,
        by: alice.clone(),
        method: "POST",
        path: FRESH.to_string(),
        body: json!({}),
    };
    for turn in [Some("other"), Some("person"), None] {
        let refused = fresh.because_of(&org, turn).await;
        assert!(fresh.refused(&refused, "always"));
    }
    assert_eq!(devices::opens_from(&org, &alice), Value::Null);
    fresh.because_of(&org, Some("owner")).await.is(200);
}
