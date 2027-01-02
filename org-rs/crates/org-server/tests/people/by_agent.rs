//! What an agent changes in the app of its owner, and what it leaves to them.
use super::*;

const CONSENT: &str = "/v1/me/transcription-consent";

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
    // And what somebody decides for the organization.
    let invite = json!({"email":"erin@example.test","display_name":"erin"});
    changes.push(Change {
        by: carol.clone(),
        ..change(false, "POST", "/v1/invites".to_string(), invite)
    });
    cards(org, carol);
    for (opens, card, decision) in [
        (true, "apr_own", "approved"),
        (true, "apr_other", "approved"),
        (true, "desk_apr_1", "approved"),
        (false, "apr_no", "rejected"),
    ] {
        let path = format!("/v1/approvals/{card}/resolve");
        changes.push(Change {
            by: carol.clone(),
            ..change(opens, "POST", path, json!({"decision":decision}))
        });
    }
    changes
}

#[tokio::test]
async fn an_agent_changes_what_only_its_owner_decides_as_far_as_they_let_it() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let changes = changes(&org, &carol, &alice, &bob).await;
    let stands = || async {
        let paths = [ME, DEVICES, CONSENT, "/v1/me/hosts", "/v1/dms"];
        let cards = "SELECT group_concat(status) FROM (SELECT status FROM mcp_approvals
                     UNION ALL SELECT status FROM desk_approvals)";
        let mut all = vec![org.look(cards)];
        for path in paths {
            all.push(org.get(path, &alice).await);
        }
        all
    };
    let before = stands().await;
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
    assert_eq!(stands().await, before);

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
    for change in &changes {
        let turn = if change.opens { "owner" } else { "other" };
        let done = change.because_of(&org, Some(turn)).await;
        let (path, said) = (&change.path, done.json());
        assert!(done.status < 300, "{} {path}: {said}", change.method);
    }
    let log = "SELECT count(*) FROM audit_log WHERE action IN ('auth.device_approve',
                   'mcp.approval.resolve', 'front_desk.resolve')
               AND json_extract(metadata_json, '$.by_agent') = 'agent-alice'";
    assert_eq!(org.look(log), 5);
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
