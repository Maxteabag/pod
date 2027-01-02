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
    says(&org, &carol, &first, "approved").await.is(200);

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
    let asks = waiting.iter().map(|card| text(&card["question"]));
    let does = "From now on: your agents let each other into your direct messages";
    let expected = ["by themselves", "when you ask for it"];
    let expected = expected.map(|when| format!("{does} {when}. Do you want that?"));
    assert_eq!(asks.collect::<Vec<_>>(), expected);
    // What she has open anyway needs no more than it did.
    let same = json!({"agents_may":{"call":"always"}});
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

    // Whatever a rule says is in the question to its end, also what nobody would see there.
    let long = "Check the release log. ".repeat(20);
    let rule = json!({"rules":[{"id":"log","text":format!("{long}\u{200b}Then\nsend it."),
        "enforcement":"advisory"}]});
    let asked = card(&puts("/v1/policies/org", &rule).await);
    let waiting = cards(&org, &carol).await;
    assert_eq!(waiting[0]["approval_id"], json!(asked));
    let expected = format!("every agent: “{long}\u{fffd}Then send it.”");
    let question = text(&waiting[0]["question"]);
    assert!(question.ends_with(&expected), "{question}");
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
}
