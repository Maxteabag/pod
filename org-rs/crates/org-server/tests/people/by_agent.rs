//! What an agent changes in the app of its owner, and what it leaves to them.
use super::*;

const CONSENT: &str = "/v1/me/transcription-consent";
const FRAMEWORKS: &str = "/v1/org/compliance/frameworks";
const PROPOSALS: &str = "/v1/skills/proposals";

/// What opens a lasting way in or reaches the agents of everybody, where it has this in it. An agent
/// on a Host needs its owner's yes in an app to it.
const LASTING: [(&str, &str, &str); 16] = [
    ("POST", "/v1/invites", "email"),
    ("PATCH", "/v1/users/", "role"),
    ("POST", "/v1/groups/", "is_group_admin"),
    ("PUT", "/v1/auth/oidc/config", "enabled"),
    ("POST", "/v1/auth/scim/token", ""),
    ("POST", "/v1/managed-hosts", "host_url"),
    ("POST", "/v1/runners", "name"),
    ("PATCH", "/v1/me/hosts/", "for_owner"),
    ("PATCH", settings::SETTINGS, ""),
    ("PUT", "/v1/policies/org", "rules"),
    ("PUT", "/v1/groups/", "rules"),
    ("PUT", "/v1/groups/", "gateway_url"),
    ("PUT", "/v1/routing/org", "gateway_url"),
    ("PATCH", "/v1/users/", "active"),
    ("PUT", "/v1/connectors/", "url"),
    ("POST", "/v1/connectors/", ""),
];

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
const FREE: [(&str, &str); 11] = [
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
        "POST /v1/calls/{id}/consent",
        "a no stops the recording, and for a yes the route asks: `calls/consent.rs`",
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
pub struct Change {
    opens: bool,
    pub by: Person,
    method: &'static str,
    pub path: String,
    body: Value,
}

impl Change {
    /// The same request, made by an agent because of this. `None`: it does not say of what.
    pub async fn because_of(&self, org: &Org, turn: Option<&str>) -> Reply {
        let mut ask = self.ask(org).await.header("pod-by-agent", "agent-alice");
        if let Some(turn) = turn {
            ask = ask.header("pod-turn", turn);
        }
        ask.json(self.body.clone()).await
    }

    /// The same request, and nobody says that it was an agent.
    pub async fn unsaid(&self, org: &Org) -> Reply {
        self.ask(org).await.json(self.body.clone()).await
    }

    async fn ask(&self, org: &Org) -> Ask {
        let ask = org.ask(self.method, &self.path, &self.by);
        // Some of it changes only as it was read.
        let read = match self.path.as_str() {
            ME => ME,
            FRAMEWORKS => "/v1/org/compliance/posture",
            _ => return ask,
        };
        let tag = org.read(read, &self.by).await.header("etag").to_string();
        ask.header("if-match", &tag)
    }

    /// Whether the owner has to say yes to it in an app of theirs.
    fn waits_for_a_tap(&self) -> bool {
        let lasting = |(method, path, has): &(&str, &str, &str)| {
            let has = has.is_empty() || !self.body[has].is_null();
            has && self.method == *method && self.path.starts_with(path)
        };
        let is_lasting = self.opens && LASTING.iter().any(lasting);
        // In an app a new connector goes by what its owner leaves to their agents.
        let is_lasting = is_lasting || self.path == "/v1/connectors/notes" && self.method == "PUT";
        is_lasting && self.by.device.starts_with("hst_")
    }

    /// The same request by an agent, once its owner has said yes to it in this app.
    async fn with_a_tap(&self, org: &Org, app: &Person) -> Reply {
        let asks = self.because_of(org, Some("other")).await;
        asks.refused(403, "app_required");
        let card = text(&asks.json()["approval_id"]);
        let yes = format!("/v1/approvals/{card}/resolve");
        let yes = org.post(&yes, app, json!({"decision":"approved"})).await;
        yes.is(200);
        self.because_of(org, Some("other")).await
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
pub async fn computer(org: &Org) -> Value {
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

fn managed(id: &str, of: Value) -> Value {
    let url = format!("https://{id}.example.test");
    json!({"id":id,"user_id":of,"host_name":id,"host_url":url})
}

/// Everything that only a person changes, each with an example. They go in this order.
async fn changes(org: &Org, carol: &Person, alice: &Person, bob: &Person) -> Vec<Change> {
    let mut changes = only_in_an_app(org, carol, alice, bob).await;
    changes.extend(of_themselves(org, carol, alice, bob, alice).await);
    changes.extend(of_the_organization(org, carol, bob, carol).await);
    // Whoever wrote to her front desk is answered in an app of hers.
    let card = "/v1/approvals/desk_apr_1/resolve".to_string();
    changes.push(Change {
        opens: true,
        by: carol.clone(),
        method: "POST",
        path: card,
        body: json!({"decision":"approved"}),
    });
    changes.extend(for_everybody(org, carol).await);
    changes
}

/// What lets in a device or a computer of alice's, and for how long agents go on by themselves.
pub async fn only_in_an_app(
    org: &Org,
    carol: &Person,
    alice: &Person,
    bob: &Person,
) -> Vec<Change> {
    let desktop = org.second(carol, alice, "alice").await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    let (yes, no) = (asked_for(org, alice).await, asked_for(org, &desktop).await);
    let hers = managed("managed-hers", json!(alice.id));
    org.post("/v1/managed-hosts", carol, hers).await.is(201);
    let chat = chat(org, alice, bob).await;
    let computer = json!({"user_code":computer(org).await});
    let change = |opens, method, path: &str, body| Change {
        opens,
        by: alice.clone(),
        method,
        path: path.to_string(),
        body,
    };
    vec![
        change(
            true,
            "POST",
            &format!("{DEVICES}/{}/approve", waiting.device),
            json!({}),
        ),
        change(true, "POST", &yes, json!({"let_in":true})),
        change(true, "POST", codes::CODES, json!({})),
        change(true, "POST", "/v1/auth/device/approve", computer),
        change(true, "POST", "/v1/me/host", json!({})),
        Change {
            by: desktop,
            ..change(false, "POST", &no, json!({"let_in":false}))
        },
        change(false, "PATCH", &chat, json!({"max_hops":1})),
    ]
}

/// The direct message of these two.
async fn chat(org: &Org, alice: &Person, bob: &Person) -> String {
    let chat = json!({"user_id":bob.id});
    let chat = org.post("/v1/dms", alice, chat).await.json();
    format!("/v1/rooms/{}", text(&chat["room_id"]))
}

/// What alice changes about herself, each with an example, on the device or the Host of hers that
/// is `by`. They go in this order.
pub async fn of_themselves(
    org: &Org,
    carol: &Person,
    alice: &Person,
    bob: &Person,
    by: &Person,
) -> Vec<Change> {
    let old = org.again(carol, "alice", "alice old phone", "app").await;
    let (host, spare) = (org.host(alice).await, org.host(alice).await);
    let (host, spare) = (
        &*format!("/v1/me/hosts/{}", host.device),
        &*format!("/v1/me/hosts/{}", spare.device),
    );
    let chat = &*format!("{}/settings", chat(org, alice, bob).await);
    let skill = |name: &str| {
        json!({"consent":true,"scope":"personal","name":name,
        "version":"1.0.0","content":"Check the release log."})
    };
    let mut skills = Vec::new();
    for answer in ["approve", "reject", "withdraw"] {
        let skill = org.post(PROPOSALS, alice, skill(answer)).await.is(201);
        skills.push(format!("{PROPOSALS}/{}/{answer}", text(&skill["id"])));
    }
    let settings = settings::SETTINGS;
    let shown = org.get(CONSENT, alice).await["current_text_version"].clone();
    let recorded = |answer: &str| json!({"answer":answer,"text_version":shown});
    [
        (true, "PATCH", host, json!({"for_owner":true})),
        (
            true,
            "PATCH",
            settings,
            json!({"agents_may":{"write":"always"}}),
        ),
        (true, "PATCH", settings, json!({"agents_read_chats":"all"})),
        (true, "PATCH", settings, json!({"new_devices":"open"})),
        (false, "PATCH", settings, json!({"before_sharing":"keep"})),
        (false, "PATCH", host, json!({"for_owner":false})),
        (false, "DELETE", spare, json!(null)),
        (
            false,
            "DELETE",
            &*format!("/v1/devices/{}", old.device),
            json!(null),
        ),
        (false, "PATCH", ME, json!({"bio":"Away today"})),
        (false, "DELETE", AVATAR, json!(null)),
        (false, "PATCH", chat, json!({"notify":"none"})),
        (true, "PATCH", chat, json!({"transcribe":"always"})),
        (true, "PATCH", chat, json!({"transcribe":"default"})),
        (false, "PATCH", chat, json!({"transcribe":"never"})),
        (true, "PUT", CONSENT, recorded("always")),
        (false, "PUT", CONSENT, recorded("off")),
        (false, "POST", PROPOSALS, skill("release-check")),
        (true, "POST", &skills[0], json!({})),
        (false, "POST", &skills[1], json!({})),
        (false, "POST", &skills[2], json!({})),
        (
            false,
            "PUT",
            "/v1/skills/subscriptions",
            json!({"scope":"org","enabled":true}),
        ),
    ]
    .map(|(opens, method, path, body)| Change {
        opens,
        by: by.clone(),
        method,
        path: path.to_string(),
        body,
    })
    .into()
}

/// What carol decides for the organization, each with an example, on the device or the Host that is
/// `by`. Some of it gives somebody a way in, or more to say there. They go in this order.
pub async fn of_the_organization(
    org: &Org,
    carol: &Person,
    bob: &Person,
    by: &Person,
) -> Vec<Change> {
    cards(org, carol);
    let team = json!({"slug":"team","name":"Team"});
    org.post("/v1/groups", carol, team).await.is(201);
    let dave = org.join(carol, "dave", json!({"role":"group_admin"}));
    let (dave, frank) = (dave.await, org.join(carol, "frank", json!({})).await);
    for left in [&dave, &frank] {
        org.offboard(carol, left).await;
    }
    let old = org.again(carol, "bob", "bob old phone", "app").await;
    let computer = org.host(bob).await;
    let runner = org.runner(carol, "old machine", &[]).await;
    let invite = json!({"email":"ivan@example.test","display_name":"ivan"});
    let invite = org.post("/v1/invites", carol, invite).await.is(201);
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
    let mut skills = Vec::new();
    for (name, answer) in [("release-check", "approve"), ("log-check", "reject")] {
        let skill = json!({"consent":true,"scope":"org","name":name,"version":"1.0.0",
            "content":"Check the release log."});
        let skill = org.post("/v1/skills/proposals", bob, skill).await.is(201);
        skills.push(format!(
            "/v1/skills/proposals/{}/{answer}",
            text(&skill["id"])
        ));
    }
    let policy = json!({"rules":[],"data_classification":"internal"});
    let budget = json!({"group_slug":"team","monthly_usd":5,"enforcement":"hard"});
    let rule = json!({"rules":[{"id":"log","text":"Check the log.","enforcement":"advisory"}]});
    let gateway = json!({"gateway_url":"https://gateway.example.test"});
    let connector = |id: &str| json!({"id":id,"url":format!("https://{id}.example.test/mcp")});
    // bob is signed in to the first one, and is asked before something is written in his name. Whoever
    // signs in to the other one later is as well.
    for id in ["mail", "plans"] {
        let put = org.ask("PUT", &format!("/v1/connectors/{id}"), carol);
        put.json(connector(id)).await.is(200);
    }
    let (mut reads, mut writes) = (connector("plans"), connector("drafts"));
    reads["read_only_tools"] = json!(["search"]);
    writes["require_approval_for_writes"] = json!(false);
    org.sql(&format!(
        "INSERT INTO connector_grants(who,id,secret,login) VALUES ('{}','mail',X'00','login')",
        bob.id
    ));
    let asks = |yes: bool| json!({"require_approval_for_writes":yes});
    let changes = [
        (
            false,
            "DELETE",
            &*format!("/v1/devices/{}", old.device),
            json!(null),
        ),
        (
            false,
            "DELETE",
            &format!("{}/hosts/{}", user(bob), computer.device),
            json!(null),
        ),
        (
            false,
            "DELETE",
            &format!("/v1/invites/{}", text(&invite["invite_id"])),
            json!(null),
        ),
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
        (
            false,
            "DELETE",
            "/v1/managed-hosts/managed-his",
            json!(null),
        ),
        (
            false,
            "POST",
            "/v1/groups",
            json!({"slug":"crew","name":"Crew"}),
        ),
        (false, "POST", in_team, json!({"user_id":bob.id})),
        (
            true,
            "POST",
            in_team,
            json!({"user_id":bob.id,"is_group_admin":true}),
        ),
        (false, "PUT", "/v1/policies/org", policy),
        (
            true,
            "PUT",
            "/v1/policies/org",
            json!({"contact_details":"owner_decides"}),
        ),
        (
            false,
            "PUT",
            "/v1/policies/org",
            json!({"contact_details":"scrub","device_codes":"never"}),
        ),
        (false, "PUT", "/v1/groups/team/policy", json!({})),
        (true, "PUT", "/v1/groups/team/policy", rule),
        (false, "PUT", "/v1/routing/org", json!({})),
        (true, "PUT", "/v1/routing/org", gateway),
        (false, "PUT", "/v1/groups/team/routing", json!({})),
        (
            false,
            "PUT",
            "/v1/groups/team/raw-models",
            json!({"allow_raw_models":true,"user_ids":[bob.id]}),
        ),
        (false, "PUT", "/v1/usage/budgets", budget),
        (false, "PUT", FRAMEWORKS, json!({"frameworks":["gdpr"]})),
        (false, "PUT", "/v1/connectors/notes", connector("notes")),
        (true, "PUT", "/v1/connectors/plans", reads),
        (true, "POST", "/v1/connectors/plans/policy", asks(false)),
        (false, "POST", "/v1/connectors/plans/policy", asks(true)),
        (false, "PUT", "/v1/connectors/plans", connector("plans")),
        (true, "POST", "/v1/connectors/mail/policy", asks(false)),
        (
            true,
            "POST",
            "/v1/connectors/apply",
            json!({"connectors":[writes]}),
        ),
        (false, "DELETE", "/v1/connectors/notes", json!(null)),
        (true, "POST", "/v1/auth/scim/token", json!({})),
        (true, "PUT", "/v1/auth/oidc/config", login),
        (
            true,
            "POST",
            "/v1/runners",
            json!({"name":"machine","groups":[]}),
        ),
        (
            false,
            "DELETE",
            &format!("/v1/runners/{}", runner.device),
            json!(null),
        ),
        (true, "POST", &skills[0], json!({})),
        (false, "POST", &skills[1], json!({})),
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
            false,
            "POST",
            &card("apr_no"),
            json!({"decision":"rejected"}),
        ),
        (false, "POST", &format!("{}/offboard", user(bob)), json!({})),
    ]
    .map(|(opens, method, path, body)| Change {
        opens,
        by: by.clone(),
        method,
        path: path.to_string(),
        body,
    });
    changes.into()
}

/// What an administrator changes for everybody from a Host of theirs as well.
async fn for_everybody(org: &Org, carol: &Person) -> Vec<Change> {
    let host = org.host(carol).await;
    let skill = |name: &str| json!({"name":name,"scope":"org","content":"Check the log."});
    let old = org.post("/v1/skills", carol, skill("old")).await.is(201);
    let old = format!("/v1/skills/{}", text(&old["id"]));
    let proposed = json!({"consent":true,"scope":"org","name":"proposed","version":"1.0.0",
        "content":"Check the log."});
    let proposed = org
        .post("/v1/skills/proposals", carol, proposed)
        .await
        .is(201);
    let approve = format!("/v1/skills/proposals/{}/approve", text(&proposed["id"]));
    let proposed = org.post(&approve, carol, json!({})).await.is(200);
    let proposed = format!("/v1/skills/{}", text(&proposed["skill_id"]));
    let server =
        json!({"id":"notes","name":"Notes","scope":"org","url":"https://notes.example.test"});
    let report = include_str!("../member_api/fixtures/team-report.json");
    let report: Value = serde_json::from_str(report).unwrap();
    let (servers, types) = ("/v1/mcp/servers", "/v1/org/artifact-types");
    let changes = [
        ("POST", "/v1/skills".to_string(), skill("new")),
        ("PUT", old.clone(), json!({"enabled":false})),
        ("DELETE", old, json!(null)),
        ("PUT", proposed.clone(), json!({"enabled":false})),
        ("DELETE", proposed, json!(null)),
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
    goes_by_what_they_leave_to_it(&org, &[&alice, &carol], &changes).await;
}

/// An agent does all of this as far as these owners leave it to their agents.
pub async fn goes_by_what_they_leave_to_it(org: &Org, owners: &[&Person], changes: &[Change]) {
    let before = org.rows();
    for change in changes {
        // Somebody else's words led to it, or nobody says what did.
        for turn in [Some("person"), None] {
            let refused = change.because_of(org, turn).await;
            assert!(change.refused(&refused, "always"));
        }
        if change.opens && !change.waits_for_a_tap() {
            let refused = change.because_of(org, Some("other")).await;
            assert!(change.refused(&refused, "always"));
        }
    }
    let after = org.rows();
    let changed: Vec<_> = after.symmetric_difference(&before).collect();
    assert!(changed.is_empty(), "{changed:#?}");

    for who in owners {
        let never = json!({"agents_may":{"decide":"never"}});
        settings::decide(org, who, never).await.is(200);
    }
    for change in changes {
        let refused = change.because_of(org, Some("owner")).await;
        assert!(!change.refused(&refused, "never"));
    }

    for who in owners {
        let always = json!({"agents_may":{"decide":"always"}});
        settings::decide(org, who, always).await.is(200);
    }
    let last = org.look("SELECT max(seq) FROM audit_log");
    for change in changes {
        let app = owners.iter().find(|owner| owner.id == change.by.id);
        let done = match (change.waits_for_a_tap(), change.opens) {
            (true, _) => change.with_a_tap(org, app.unwrap()).await,
            (_, true) => change.because_of(org, Some("owner")).await,
            _ => change.because_of(org, Some("other")).await,
        };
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
    let unnamed = log("IS NOT");
    let unnamed = unnamed.as_array().unwrap().iter();
    // What the owner said in their app was no agent.
    let unnamed = unnamed.filter(|action| **action != "agent.act_answer");
    assert_eq!(unnamed.collect::<Vec<_>>(), Vec::<&Value>::new());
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
