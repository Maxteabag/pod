//! What opens a lasting way into the organization waits for a yes in an app of the owner's when an
//! agent on a Host of theirs asks for it.
use super::*;

const APPROVALS: &str = "/v1/approvals";

/// An agent on this Host asks for it, because of this.
async fn asks(org: &Org, host: &Person, turn: &str, path: &str, body: Value) -> Reply {
    let method = if path.starts_with("/v1/users/") {
        "PATCH"
    } else {
        "POST"
    };
    let ask = org.ask(method, path, host).header("pod-turn", turn);
    ask.header("pod-by-agent", "agent-carol").json(body).await
}

/// The card that this refusal speaks of.
fn card(reply: &Reply) -> String {
    reply.refused(403, "app_required");
    let said = reply.json();
    assert!((590..=600).contains(&said["expires_in"].as_i64().unwrap()));
    text(&said["approval_id"])
}

async fn says(org: &Org, who: &Person, card: &str, decision: &str) -> Reply {
    let path = format!("{APPROVALS}/{card}/resolve");
    org.post(&path, who, json!({"decision":decision})).await
}

async fn cards(org: &Org, who: &Person) -> Vec<Value> {
    let listed = org.get(APPROVALS, who).await;
    listed["approvals"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_yes_in_the_app_is_good_for_exactly_what_was_asked_and_once() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let host = org.host(&carol).await;
    let path = format!("/v1/users/{}", bob.id);
    let role = |role: &str| json!({"role":role});
    let administrator = || asks(&org, &host, "other", &path, role("org_admin"));
    let mut events = org.listen(EVENTS, &carol, "").await;

    let first = card(&administrator().await);
    assert_eq!(events.next("me_updated").await.data["change"], "approvals");
    // The same once more is the same question.
    assert_eq!(card(&administrator().await), first);
    let waiting = cards(&org, &carol).await;
    let question = "Make “bob” (“bob@example.test”) an administrator of org-alpha?";
    let shown = waiting.iter().map(|card| {
        let about = (&card["server_id"], &card["tool_name"], &card["question"]);
        (
            text(&card["approval_id"]),
            json!([about.0, about.1, about.2]),
        )
    });
    let shown = shown.collect::<Vec<_>>();
    let asked_by = "“agent-carol” on “host-example”";
    assert_eq!(
        shown,
        [(first.clone(), json!([asked_by, question, question]))]
    );
    // A yes in the last seconds is as good as an early one.
    org.sql("UPDATE act_cards SET expires_at = expires_at - 590000");
    let yes = says(&org, &carol, &first, "approved").await.is(200);
    let is_good_for = yes["expires_at"].as_i64().unwrap() - org_core::now_ms();
    assert!((590_000..=600_000).contains(&is_good_for), "{is_good_for}");

    // Another request does not profit from it, and the one that was meant does so once.
    let other = asks(&org, &host, "other", &path, role("org_owner")).await;
    assert_ne!(card(&other), first);
    administrator().await.is(200);
    let is_role = |role: &str| {
        let sql = format!("SELECT role FROM users WHERE id = '{}'", bob.id);
        assert_eq!(org.look(&sql), role);
    };
    is_role("org_admin");
    let member = asks(&org, &host, "other", &path, role("member")).await;
    member.is(200);
    assert_ne!(card(&administrator().await), first);
    is_role("member");
}

#[tokio::test]
async fn nobody_but_the_owner_says_yes_and_a_no_stands() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
    let (host, other) = (org.host(&carol).await, org.host(&carol).await);
    let invite = json!({"email":"ivan@example.test","display_name":"ivan","role":"org_admin"});
    let invites = || asks(&org, &host, "owner", "/v1/invites", invite.clone());
    let asked = card(&invites().await);
    for (who, status, code) in [
        (&host, 403, "person_required"),
        (&erin, 404, "approval_not_found"),
        (&bob, 404, "approval_not_found"),
    ] {
        let refused = says(&org, who, &asked, "approved").await;
        refused.refused(status, code);
    }
    // An agent that uses her app could be the one that asks.
    let path = format!("{APPROVALS}/{asked}/resolve");
    let ask = org.ask("POST", &path, &carol).header("pod-turn", "owner");
    let ask = ask.header("pod-by-agent", "agent-carol");
    let refused = ask.json(json!({"decision":"approved"})).await;
    refused.refused(403, "person_required");
    for who in [&erin, &bob, &other] {
        assert!(cards(&org, who).await.is_empty());
    }
    // Her Host sees what becomes of it.
    let seen = |cards: Vec<Value>| json!([cards[0]["approval_id"], cards[0]["status"]]);
    assert_eq!(seen(cards(&org, &host).await), json!([asked, "pending"]));

    says(&org, &carol, &asked, "rejected").await.is(200);
    assert_eq!(seen(cards(&org, &host).await), json!([asked, "rejected"]));
    assert!(cards(&org, &carol).await.is_empty());
    let refused = invites().await;
    refused.refused(403, "agents_may_not");
    assert_eq!(refused.json()["ask_owner"], false);
    let late = says(&org, &carol, &asked, "approved").await;
    late.refused(409, "approval_already_resolved");

    // After a while it may ask anew.
    org.sql("UPDATE act_cards SET expires_at = created_at");
    let anew = card(&invites().await);
    assert_ne!(anew, asked);
    // And it is over with the Host that asked.
    let path = format!("/v1/me/hosts/{}", host.device);
    org.ask("DELETE", &path, &carol).send("").await.is(204);
    assert!(cards(&org, &carol).await.is_empty());
    let late = says(&org, &carol, &anew, "approved").await;
    late.refused(410, "approval_expired");
}

/// Otherwise a `never` would hold only as long as the Host keeps to it.
#[tokio::test]
async fn what_the_owner_shut_an_agent_opens_only_with_their_yes() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let sets = |turn: &'static str, patch: Value| {
        let ask = org.ask("PATCH", settings::SETTINGS, &host);
        let ask = ask.header("pod-by-agent", "agent-carol");
        ask.header("pod-turn", turn).json(patch)
    };
    let shut = json!({"agents_may":{"seat":"never"}});
    sets("other", shut.clone())
        .await
        .refused(403, "agents_may_not");
    sets("owner", shut).await.is(200);
    let seat = |word: &str| json!({"agents_may":{"seat":word},"before_sharing":"keep"});
    for word in ["asked", "always"] {
        card(&sets("owner", seat(word)).await);
    }
    let waiting = cards(&org, &carol).await;
    let questions = waiting.iter().map(|card| text(&card["question"]));
    let does = "From now on: your agents let each other into your direct messages";
    let expected = ["by themselves", "when you ask for it"];
    let expected = expected.map(|when| format!("{does} {when}. Do you want that?"));
    assert_eq!(questions.collect::<Vec<_>>(), expected);
    // What she has open anyway needs no more than it did.
    let open = json!({"new_devices":"open"});
    let by_her = org.ask("PATCH", settings::SETTINGS, &carol).json(open);
    by_her.await.is(200);
    let same = json!({"agents_may":{"call":"always"},"new_devices":"open"});
    sets("owner", same).await.is(200);
}

/// The owner sees all of it, and says yes to what they saw.
#[tokio::test]
async fn a_yes_falls_when_something_has_changed_since() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let puts = |path: &'static str, body: &Value| {
        let ask = org.ask("PUT", path, &host).header("pod-turn", "other");
        let ask = ask.header("pod-by-agent", "agent-carol");
        ask.json(body.clone())
    };
    let routing = "/v1/routing/org";
    let goes_to = |to: &str| json!({"gateway_url":format!("https://{to}.example.test")});
    let asked = card(&puts(routing, &goes_to("one")).await);
    says(&org, &carol, &asked, "approved").await.is(200);
    org.ask("PUT", routing, &carol)
        .json(goes_to("two"))
        .await
        .is(200);
    let anew = card(&puts(routing, &goes_to("one")).await);
    assert_ne!(anew, asked);
    let waiting = cards(&org, &carol).await;
    assert_eq!(waiting.len(), 1);
    let about = json!({"for":"org-alpha","gateway_url":"https://one.example.test",
        "previous_gateway_url":"https://two.example.test"});
    assert_eq!(waiting[0]["arguments"], about);
    says(&org, &carol, &anew, "approved").await.is(200);
    puts(routing, &goes_to("one")).await.is(200);

    // Whatever a rule says is in the question to its end, also what nobody would see there. Some
    // writing and some pictures need such signs.
    let long = "Check the release log. ".repeat(20);
    let needed =
        "\u{645}\u{6cc}\u{200c}\u{631}\u{648}\u{62f} \u{1f469}\u{200d}\u{1f467} \u{2764}\u{fe0f}";
    let unseen = format!(
        "\u{200b}Then\nsend it.\u{e0101} No\u{200d}w\u{fe01}.\u{200c} \u{fe0f}{needed}\u{200d}\u{fe0e}\u{fe0f}"
    );
    let rule = json!({"rules":[{"id":"log","text":format!("{long}{unseen}"),
        "enforcement":"advisory"}]});
    let asked = card(&puts("/v1/policies/org", &rule).await);
    let waiting = cards(&org, &carol).await;
    assert_eq!(waiting[0]["approval_id"], json!(asked));
    let seen = format!(
        "\u{fffd}Then send it.\u{fffd} No\u{fffd}w\u{fffd}.\u{fffd} \u{fffd}{needed}\u{200d}\u{fffd}\u{fffd}"
    );
    let expected = format!("every agent: “{long}{seen}”, as the rule “log” with “advisory”");
    let question = text(&waiting[0]["question"]);
    assert!(question.ends_with(&expected), "{question}");
}

/// Whoever asks chose all of this, and the owner goes by what the question says.
#[tokio::test]
async fn a_question_says_where_it_leads_and_what_it_was_until_now() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let team = json!({"slug":"team","name":"Team"});
    org.post("/v1/groups", &carol, team).await.is(201);
    let room = json!({"name":"room-shared"});
    let room = org.post("/v1/rooms", &carol, room).await.is(201)["room_id"].clone();

    let login = |keys: &str, roles: Value| {
        json!({"enabled":true,"client_id":"client","group_role_map":roles,
            "issuer_url":"https://login.example.test",
            "authorization_endpoint":"https://login.example.test/start",
            "token_endpoint":"https://tokens.example.test/","jwks_uri":keys})
    };
    let signs_in = |keys: &str| {
        format!(
            "Let everybody in to org-alpha whom “https://login.example.test/” signs in for \
             “client”? They sign in at “https://login.example.test/start”, \
             “https://tokens.example.test/” says who they are, and {keys} has the keys to that."
        )
    };
    let has = |group: &str, role: &str| {
        format!(" Whoever has “{group}” among their “groups” there is {role} here.")
    };
    let (keys, others) = ("https://keys.example.test/all", "https://far.example.test/");
    let roles = json!({"staff":"org_admin","partners":"external_guest","west":"member"});
    let (staff, west) = (has("staff", "an administrator"), has("west", "a member"));
    let first = format!(
        "{}{}{staff}{west}",
        signs_in(&format!("“{keys}”")),
        has("partners", "a guest")
    );
    let then = format!(
        "{}{}{}{staff}{west}",
        signs_in(&format!("“{others}” (until now “{keys}”)")),
        has("everyone", "an administrator (until now a member)"),
        has("partners", "a member (until now a guest)")
    );
    let more = json!({"staff":"org_admin","everyone":"org_admin","west":"member"});

    // The beginning of this address looks like home, and another one leads to what stands first.
    let far = format!(
        "https://org-alpha.example.test.{}example.test/",
        "way.".repeat(30)
    );
    let next = json!({"id":"next","user_id":null,"host_name":"next","host_url":far});
    let gateway = |url: &str| json!({"gateway_url":url});
    let says_to = |to: &str| {
        format!(
            "Send what the agents of everybody in org-alpha say to {to}, and let them do what \
             comes back?"
        )
    };
    let notes = |issuer: Value| json!({"id":"notes","url":"https://notes.example.test/mcp","issuer":issuer});
    let uses = |more: &str| {
        let at = "“notes” at “https://notes.example.test/mcp”";
        format!("Let everybody's agents use this connector: {at}{more}?")
    };
    let mail = json!({"id":"mail","url":"https://mail.example.test/mcp",
        "require_approval_for_writes":false});
    // Of a tool the whole name counts, and it may be a long one.
    let long = format!("delete_{}", "page_".repeat(20));
    let plans = |tools: &[&str]| json!({"id":"plans","url":"https://plans.example.test/mcp","read_only_tools":tools});
    let at_plans = |more: &str| {
        let at = "“plans” at “https://plans.example.test/mcp”";
        format!("Let everybody's agents use this connector: {at}, and from now on let them {more} there without asking?")
    };
    let invite = json!({"email":"ivan@example.test","display_name":"ivan","role":"org_admin",
        "groups":["team"],"room_ids":[room]});
    let (sign_in, connector) = ("/v1/auth/oidc/config", "/v1/connectors/notes");
    for (method, path, body, question) in [
        ("PUT", sign_in, login(keys, roles), first),
        ("PUT", sign_in, login(others, more), then),
        (
            "POST",
            "/v1/managed-hosts",
            next,
            format!("Let the agents of everybody in org-alpha work on “next” at “{far}”?"),
        ),
        (
            "PUT",
            "/v1/routing/org",
            gateway("https://far.example.test\\.org-alpha.example.test"),
            says_to("“https://far.example.test/.org-alpha.example.test”"),
        ),
        (
            "PUT",
            "/v1/routing/org",
            gateway("https://near.example.test/"),
            says_to(
                "“https://near.example.test/” (until now \
                 “https://far.example.test/.org-alpha.example.test”)",
            ),
        ),
        ("PUT", connector, notes(Value::Null), uses("")),
        (
            "PUT",
            connector,
            notes(json!("https://login.example.test/")),
            uses(
                " with the sign-in of “https://login.example.test/” (until now at \
                 “https://notes.example.test/mcp”)",
            ),
        ),
        (
            "POST",
            "/v1/connectors/apply",
            json!({"connectors":[mail,plans(&["search", &long])]}),
            format!(
                "Let everybody's agents use this connector: “mail” at \
                 “https://mail.example.test/mcp”, and let them write there without asking; “plans” \
                 at “https://plans.example.test/mcp”, and let them use the tools “search” and \
                 “{long}” there without asking?"
            ),
        ),
        (
            "PUT",
            "/v1/connectors/plans",
            plans(&["move", "search", &long]),
            at_plans("use the tool “move”"),
        ),
        (
            "POST",
            "/v1/connectors/plans/policy",
            json!({"require_approval_for_writes":false}),
            at_plans("write"),
        ),
        // Nobody is asked there now, and about this one nobody would be afterwards.
        (
            "PUT",
            "/v1/connectors/plans",
            json!({"id":"plans","url":"https://plans.example.test/mcp",
                "require_approval_for_writes":false,"read_only_tools":["drop","move","search",&long]}),
            at_plans("use the tool “drop”")
                .replace('?', ", also when they have to ask there again?"),
        ),
        (
            "POST",
            "/v1/invites",
            invite,
            "Invite “ivan@example.test” to org-alpha as an administrator, and let them into the \
             group “team” and the room “room-shared”?"
                .to_string(),
        ),
    ] {
        let asks = || {
            let ask = org.ask(method, path, &host).header("pod-turn", "other");
            let ask = ask.header("pod-by-agent", "agent-carol");
            ask.json(body.clone())
        };
        let asked = card(&asks().await);
        let waiting = cards(&org, &carol).await;
        assert_eq!(waiting[0]["question"], json!(question));
        says(&org, &carol, &asked, "approved").await.is(200);
        let done = asks().await;
        assert!(done.status < 300, "{path}: {}", done.json());
    }
}

/// The route says what of a request counts, and nothing else that stands in it hides that.
#[tokio::test]
async fn whatever_opens_a_connector_is_asked_about_in_every_form_of_it() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let connector = |id: &str, at: &str, asks: bool| {
        json!({"id":id,"url":format!("https://{at}.example.test/mcp"),
            "require_approval_for_writes":asks})
    };
    let both =
        json!({"connectors":[connector("plans", "plans", true),connector("open", "open", false)]});
    org.post("/v1/connectors/apply", &carol, both).await.is(200);
    let before = org.get("/v1/connectors", &carol).await;
    let policy = "/v1/connectors/plans/policy";
    let hides = |with: Value| json!({"require_approval_for_writes":false,"connectors":with});
    let mut names_one = connector("open", "open", false);
    names_one["read_only_tools"] = json!(["delete_all"]);
    for (method, path, body) in [
        ("POST", policy, hides(json!([]))),
        (
            "POST",
            policy,
            hides(json!([{"require_approval_for_writes":true}])),
        ),
        ("PUT", "/v1/connectors/open", names_one),
        // Whoever signs in at the new address was never asked there.
        (
            "PUT",
            "/v1/connectors/open",
            connector("open", "elsewhere", false),
        ),
    ] {
        let sends = |who: &Person, turn: &str| {
            let ask = org.ask(method, path, who).header("pod-turn", turn);
            ask.header("pod-by-agent", "agent-carol").json(body.clone())
        };
        let by_itself = sends(&carol, "other").await;
        by_itself.refused(403, "agents_may_not");
        card(&sends(&host, "owner").await);
    }
    assert_eq!(org.get("/v1/connectors", &carol).await, before);
}

/// Whoever asks wrote some of the words in the question.
#[tokio::test]
async fn what_somebody_wrote_is_told_from_the_question() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let long = format!("m”?\n\u{202e}{}", "x".repeat(200));
    let runner = json!({"name":long,"groups":[]});
    let asked = card(&asks(&org, &host, "other", "/v1/runners", runner).await);
    let waiting = cards(&org, &carol).await;
    assert_eq!(waiting[0]["approval_id"], json!(asked));
    let question = text(&waiting[0]["question"]);
    let name = format!("m'? \u{fffd}{}…", "x".repeat(75));
    let expected = format!("Let the machine “{name}” run agents for org-alpha?");
    assert_eq!(question, expected);

    // So is the name of a janitor.
    let config = json!({"hook":"interval","debounce_seconds":0,"interval_seconds":600,
        "idle_threshold_seconds":0,"model":"","tier":"eu","prompt":"Note it.","enabled":true});
    let module = json!({"management":"org_default","org_name":null,"group_name":null,
        "reason":null,"locked_fields":[],"allowed_tiers":null,
        "janitor_defaults":{"one”: “Yes.” To “two":config}});
    let ask = org.ask("PUT", "/v1/policies/org", &host);
    let ask = ask.header("pod-turn", "other");
    let ask = ask.header("pod-by-agent", "agent-carol");
    card(&ask.json(json!({"modules":{"intentions":module}})).await);
    let waiting = cards(&org, &carol).await;
    let expected = "Tell the agents of everybody in org-alpha this? \
        To the janitor “one': 'Yes.' To 'two of intentions”: “Note it.”";
    assert_eq!(waiting[0]["question"], expected);
}
