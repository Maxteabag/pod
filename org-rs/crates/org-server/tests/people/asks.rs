//! An agent on a member's Host asks for a new device, and the member says yes or no in their app.
use super::by_agent::computer;
use super::*;

const ASKS: &str = "/v1/me/devices/asks";

/// An agent on this Host asks for it, because of this.
async fn asks(org: &Org, host: &Person, turn: &str, what: Value) -> Reply {
    let ask = org.ask("POST", ASKS, host).header("pod-turn", turn);
    ask.header("pod-by-agent", "agent-alice").json(what).await
}

fn phone() -> Value {
    json!({"kind":"app","device_name":"Alice's iPhone"})
}

fn of(ask: &Value) -> String {
    format!("{ASKS}/{}", text(&ask["ask_id"]))
}

async fn says(org: &Org, who: &Person, ask: &Value, answer: &str) -> Reply {
    let path = format!("{}/answer", of(ask));
    org.post(&path, who, json!({"answer":answer})).await
}

/// What the Host hears of it, which is all there is to hear.
async fn state(org: &Org, host: &Person, ask: &Value) -> String {
    let heard = org.get(&of(ask), host).await;
    let state = text(&heard["state"]);
    assert_eq!(heard, json!({"ask_id":ask["ask_id"],"state":state}));
    state
}

#[tokio::test]
async fn an_agent_asks_for_a_device_and_hears_yes_or_no() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let host = org.host(&alice).await;
    let mut events = org.listen(EVENTS, &alice, "").await;

    // Nobody has to say yes to the question itself, for it lets nobody in.
    let ask = asks(&org, &host, "other", phone()).await.is(201);
    assert_eq!(ask["state"], "open");
    assert!((590..=600).contains(&ask["expires_in"].as_i64().unwrap()));
    assert_eq!(
        events.next("me_updated").await.data["change"],
        "device_asks"
    );
    let again = asks(&org, &host, "owner", phone()).await.is(200);
    assert_eq!(again["ask_id"], ask["ask_id"]);
    let code = computer(&org).await;
    let typed = text(&code).to_lowercase();
    let laptop = json!({"kind":"host","user_code":typed});
    let laptop = asks(&org, &host, "other", laptop).await.is(201);
    // It is open for no longer than the code.
    assert!(laptop["expires_in"].as_i64().unwrap() <= 300);

    let mut open = org.get(ASKS, &alice).await;
    for ask in open["asks"].as_array_mut().unwrap() {
        let times = [ask["asked_at"].take(), ask["expires_at"].take()];
        assert!(times[0].as_i64() < times[1].as_i64());
    }
    let asked = |ask: &Value, kind: &str, name: &str, code: &Value| {
        json!({"ask_id":ask["ask_id"],"kind":kind,"name":name,"user_code":code,
            "by_agent":"agent-alice","host_id":host.device,"host_name":"host-example",
            "asked_at":null,"expires_at":null})
    };
    let expected = [
        asked(&ask, "app", "Alice's iPhone", &Value::Null),
        asked(&laptop, "host", "next", &code),
    ];
    assert_eq!(open, json!({ "asks": expected }));

    // Nobody came in by that.
    let devices = org.get(DEVICES, &alice).await;
    assert_eq!(devices["devices"].as_array().unwrap().len(), 1);
    for _ in 0..2 {
        let no = says(&org, &alice, &ask, "no").await.is(200);
        assert_eq!(no, json!({"ask_id":ask["ask_id"],"state":"no"}));
    }
    let other = says(&org, &alice, &ask, "yes").await;
    other.refused(409, "ask_answered");
    assert_eq!(state(&org, &host, &ask).await, "no");
    // She lets in the computer as always, and that was her yes, whatever the app says of it.
    let approve = json!({ "user_code": code });
    let approved = org.post("/v1/auth/device/approve", &alice, approve).await;
    approved.is(200);
    assert_eq!(state(&org, &host, &laptop).await, "yes");
    says(&org, &alice, &laptop, "yes").await.is(200);
    assert_eq!(org.get(ASKS, &alice).await, json!({"asks":[]}));
}

#[tokio::test]
async fn only_an_agent_asks_and_only_the_member_answers() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let (host, beside) = (org.host(&alice).await, org.host(&alice).await);
    let path = format!("/v1/me/hosts/{}", beside.device);
    let ask = org.ask("PATCH", &path, &alice);
    ask.json(json!({"for_owner":false})).await.is(200);
    for (who, turn, code) in [
        (&alice, "owner", "agent_required"),
        (&beside, "owner", "host_may_not"),
        (&host, "person", "agents_may_not"),
    ] {
        let refused = asks(&org, who, turn, phone()).await;
        refused.refused(403, code);
    }
    let unsaid = org.post(ASKS, &host, phone()).await;
    unsaid.refused(403, "agent_required");
    for (what, status, code) in [
        (
            json!({"kind":"app","device_name":"Alice\u{202e}"}),
            400,
            "invalid_device_name",
        ),
        (
            json!({"kind":"host","user_code":"ABCD-EFGH"}),
            404,
            "user_code_not_found",
        ),
    ] {
        let refused = asks(&org, &host, "other", what).await;
        refused.refused(status, code);
    }

    let ask = asks(&org, &host, "other", phone()).await.is(201);
    let waiting = org.again(&carol, "alice", "alice tablet", "app").await;
    for (who, status, code) in [
        (&bob, 404, "ask_not_found"),
        (&host, 403, "person_required"),
        (&waiting, 403, "device_not_approved"),
    ] {
        let refused = says(&org, who, &ask, "yes").await;
        refused.refused(status, code);
    }
    for who in [&alice, &bob, &beside] {
        let refused = org.read(&of(&ask), who).await;
        refused.refused(404, "ask_not_found");
    }
    org.read(ASKS, &host).await.refused(403, "person_required");
    assert_eq!(org.get(ASKS, &bob).await, json!({"asks":[]}));
    let maybe = says(&org, &alice, &ask, "maybe").await;
    maybe.refused(400, "invalid_answer");
    assert_eq!(state(&org, &host, &ask).await, "open");

    // The organization lets in each device itself, and a computer as before.
    let policy = json!({"rules":[],"data_classification":"internal","device_codes":"never"});
    let set = org.ask("PUT", "/v1/policies/org", &carol).json(policy);
    set.await.is(200);
    let other = json!({"kind":"app","device_name":"Alice's iPad"});
    let refused = asks(&org, &host, "other", other).await;
    refused.refused(403, "org_policy_forbids");
    let laptop = json!({"kind":"host","user_code":computer(&org).await});
    asks(&org, &host, "other", laptop).await.is(201);
}

#[tokio::test]
async fn a_question_is_over_with_its_time_and_with_the_host_that_asked() {
    for end in ["time", "host"] {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let host = org.host(&alice).await;
        let ask = asks(&org, &host, "other", phone()).await.is(201);
        match end {
            "time" => org.sql("UPDATE device_asks SET expires_at = asked_at"),
            _ => {
                let path = format!("/v1/me/hosts/{}", host.device);
                let ask = org.ask("PATCH", &path, &alice);
                ask.json(json!({"for_owner":false})).await.is(200);
            }
        }
        assert_eq!(state(&org, &host, &ask).await, "gone", "{end}");
        assert_eq!(org.get(ASKS, &alice).await, json!({"asks":[]}), "{end}");
        let late = says(&org, &alice, &ask, "yes").await;
        late.refused(410, "ask_expired");
    }
}
