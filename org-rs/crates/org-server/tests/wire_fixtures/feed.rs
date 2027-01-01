//! alice's Host pulls what is new for an agent of hers, and has it told of what happens to a report
//! of bob's and of what he writes.
use super::dms::all;
use super::*;

/// Something of this person's that the examples only name.
async fn has(wire: &mut Wire, name: &str, path: &str, who: &str, body: Value) -> Value {
    let who = wire.person(who).clone();
    let made = wire.org.post(path, &who, body).await;
    assert!([200, 201].contains(&made.status), "{name}: {}", made.json());
    let made = made.json();
    let id = made["room_id"].as_str().or(made["id"].as_str());
    wire.name(name, id.expect("an ID"));
    made
}

pub async fn an_agent_keeps_up(wire: &mut Wire) {
    let carol = wire.org.found("carol").await;
    let group = json!({"groups":["engineering"]});
    for name in ["alice", "bob"] {
        let person = wire.org.join(&carol, name, group.clone()).await;
        wire.sign_in(name, &person);
        wire.name(&format!("usr_{name}"), &person.id);
    }
    let (alice, bob) = (wire.person("alice").clone(), wire.person("bob").clone());
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    let team = json!({"name":"Engineering","group_slug":"engineering"});
    has(wire, "room_team", "/v1/rooms", "bob", team).await;
    has(
        wire,
        "room_alice_bob",
        "/v1/dms",
        "alice",
        json!({"user_id":bob.id}),
    )
    .await;
    let talk = format!("/v1/rooms/{}", wire.real("room_alice_bob"));
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice"});
    let seat = wire.org.post(&format!("{talk}/agents"), &alice, seat).await;
    seat.is(201);

    let artifacts = "/v1/artifacts";
    let report = json!({"title":"Release report","content":"# First","scope":"org",
        "artifact_kind":"report","version_label":"v1"});
    has(wire, "art_report", artifacts, "bob", report).await;
    let notes = json!({"title":"Notes","content":"# Notes","scope":"private"});
    has(wire, "art_notes", artifacts, "bob", notes).await;
    let draft = json!({"title":"Draft","content":"# Draft","scope":"private"});
    has(wire, "art_draft", artifacts, "alice", draft).await;
    let messages = format!("{talk}/messages");
    let said = json!({"body":"The report is out"});
    wire.org.post(&messages, &bob, said).await.is(201);
    all(
        wire,
        &[
            "pull",
            "pull-agent-name-not-allowed",
            "subscribe-artifact",
            "subscribe-room",
            "subscribe-scope",
            "subscribe-again",
            "subscriptions",
            "subscribe-by-person",
            "subscribe-room-forbidden",
            "subscribe-artifact-forbidden",
            "subscribe-scope-forbidden",
            "subscribe-scope-invalid",
            "subscribe-topic-unknown",
            "subscribe-topic-elsewhere",
            "subscribe-dm-required",
            "subscribe-two-things",
            "events-subscription-not-found",
        ],
    )
    .await;

    let at = |name: &str| format!("{artifacts}/{}", wire.real(name));
    let second = json!({"content":"# Second","version_label":"v2","expected_revision":1});
    let ask = wire.org.ask("PUT", &at("art_report"), &bob);
    ask.json(second).await.is(200);
    let said = json!({"body":"Did you see the second version?"});
    wire.org.post(&messages, &bob, said).await.is(201);
    let ask = wire.org.ask("DELETE", &at("art_draft"), &alice);
    ask.send("").await.is(200);
    let open = json!({"scope":"org","scope_role":"view","members":[],
        "expected_sharing_revision":1});
    let ask = wire
        .org
        .ask("PUT", &format!("{}/sharing", at("art_notes")), &bob);
    ask.json(open).await.is(200);
    all(wire, &["pull-since", "pull-page", "pull-next-page"]).await;
    for event in ["artifact-updated", "message", "artifact-opened"] {
        wire.heard(&format!("event-{event}")).await;
    }
    all(wire, &["unsubscribe", "unsubscribe-again"]).await;
}
