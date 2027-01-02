//! The recording of a call between two people, and the text that they or their agents add to it.

use super::two::{CHAT, between_two, between_two_where};
use super::*;

const TWO: [&str; 2] = ["usr-alice", "usr-bob"];

impl Scene {
    /// What this agent, or its owner (`""`), does about a call.
    async fn acts(&self, by: &str, method: Method, path: &str, body: Value) -> (u16, Value) {
        let path = format!("/orgs/org-alpha/calls/{path}");
        match by {
            "" => self.host.asks(method, &path, body).await,
            by => self.host.agent_asks(by, method, &path, body).await,
        }
    }

    async fn call(&self, id: &str) -> Value {
        let mut shown = done(self.acts("", Method::GET, id, Value::Null).await);
        shown["call"].take()
    }

    /// What the server was asked to change about calls: how, by which agent, and on whose word.
    fn changes(&self) -> Vec<(String, String, String)> {
        let asked = self.org.received().into_iter();
        let asked = asked.filter(|it| it.path.starts_with("/v1/calls/") && it.method != "GET");
        let word = |said: Option<String>| said.unwrap_or_default();
        asked
            .map(|it| (it.method, word(it.agent), word(it.turn)))
            .collect()
    }

    /// The one card that waits for the owner in this agent's chat.
    fn card(&self, session: &str) -> Value {
        let mut cards = crate::library::decisions_of(&self.host.app, session);
        cards.retain(|card| card["decision"]["status"] == "pending");
        assert_eq!(cards.len(), 1, "{cards:?}");
        cards.remove(0)
    }
}

fn change(how: &str, by: &str, word: &str) -> (String, String, String) {
    (how.to_owned(), by.to_owned(), word.to_owned())
}

#[tokio::test]
async fn either_of_the_two_writes_a_call_down_and_the_first_text_stands() {
    let scene = between_two("recordings-text").await;
    scene.is_let_in(HERS).await;
    let call = scene.org.recorded(CHAT, &TWO, "the voices of both");
    let shown = done(scene.acts(HERS, Method::GET, &call, Value::Null).await);
    let shown = &shown["call"];
    assert_eq!(
        (&shown["transcript_state"], &shown["recording"]["state"]),
        (&json!("none"), &json!("ready")),
        "{shown}"
    );

    // An agent that reads their chat adds one by itself, and says that it was it. Keys stay here.
    let text = format!("{call}/transcript");
    let said = json!({ "text": format!("Bob: the key is {KEY}") });
    let added = done(scene.acts(HERS, Method::PUT, &text, said).await);
    assert_eq!(
        added["call"]["transcript_posted_by"],
        json!({ "user_id": "usr-alice", "agent_name": HERS })
    );
    assert_eq!(added["taken_out"]["count"], 1, "{added}");
    assert!(!scene.org.knows(KEY));
    // It did not say who said what, so there is one text and there are no pieces.
    let in_pieces = format!("{text}?format=json");
    let read = done(scene.acts(HERS, Method::GET, &in_pieces, Value::Null).await);
    let whole = read["text"].as_str().unwrap();
    assert!(whole.starts_with("Bob: the key is"), "{read}");
    assert_eq!(read["segments"], json!([]), "{read}");
    // Its owner corrects it, piece by piece. Nobody is named beside them.
    let pieces = json!([{ "speaker": "usr-bob", "start_ms": 0, "end_ms": 900, "text": "Friday." }]);
    let pieces = json!({ "segments": pieces });
    done(scene.acts("", Method::PUT, &text, pieces).await);
    let read = done(scene.acts(HERS, Method::GET, &text, Value::Null).await);
    assert!(
        read["content"].as_str().unwrap().contains("Friday."),
        "{read}"
    );
    assert_eq!(read["posted_by"]["agent_name"], Value::Null, "{read}");
    let read = done(scene.acts(HERS, Method::GET, &in_pieces, Value::Null).await);
    assert_eq!(
        (&read["text"], &read["segments"][0]["text"]),
        (&Value::Null, &json!("Friday.")),
        "{read}"
    );
    assert_eq!(
        scene.changes(),
        [change("PUT", HERS, "person"), change("PUT", "", "")]
    );

    for wrong in [
        json!({}),
        json!({ "text": " " }),
        json!({ "text": "One.", "segments": [] }),
        json!({ "segments": [{ "speaker": "usr-bob", "start_ms": 0, "end_ms": 1 }] }),
    ] {
        let answer = scene.acts(HERS, Method::PUT, &text, wrong).await;
        assert_eq!(refused(&answer), (400, "invalid_transcript"));
    }

    // Of a call that Bob wrote down first his text stands.
    let call = scene.org.recorded(CHAT, &TWO, "the voices of both");
    scene.org.writes_down("usr-bob", &call, "As I heard it.");
    let text = format!("{call}/transcript");
    let late = scene
        .acts(HERS, Method::PUT, &text, json!({ "text": "Mine." }))
        .await;
    assert_eq!(refused(&late), (409, "transcript_exists"));
    assert_eq!(late.1["posted_by"]["user_id"], "usr-bob", "{late:?}");
}

#[tokio::test]
async fn what_is_left_of_a_call_goes_on_the_word_of_its_owner_alone() {
    let scene = between_two("recordings-gone").await;
    scene.is_let_in(HERS).await;
    let call = scene.org.recorded(CHAT, &TWO, "the voices of both");
    let (recording, text) = (format!("{call}/recording"), format!("{call}/transcript"));
    done(
        scene
            .acts(HERS, Method::PUT, &text, json!({ "text": "On Friday." }))
            .await,
    );
    let added = scene.changes().len();

    // They do it in the organization's app, and here an agent does that they told to.
    let themselves = scene
        .acts("", Method::DELETE, &recording, Value::Null)
        .await;
    assert_eq!(refused(&themselves), (403, "person_required"));
    // In any other turn it asks them.
    let asked = done(
        scene
            .acts(HERS, Method::DELETE, &recording, Value::Null)
            .await,
    );
    assert!(
        asked["asked"].is_object() && asked["deleted"] == false,
        "{asked}"
    );
    let card = scene.card(HERS);
    assert_eq!(
        card["decision"]["said"]["key"], "org.ask.delete_recording",
        "{card}"
    );
    assert_eq!(scene.changes().len(), added, "nothing was asked there yet");
    let id = card["decision"]["decision_id"].as_str().unwrap();
    let yes = json!({ "choice": "accepted", "expected_revision": card["decision"]["revision"] });
    let resolve = format!("/decisions/{id}/resolve");
    let yes = scene.host.asks(Method::POST, &resolve, yes);
    assert_eq!(yes.await.0, 200);
    until("the recording to be gone", async || {
        scene.call(&call).await["recording"]["state"] == "deleted"
    })
    .await;
    let now = scene.call(&call).await;
    assert_eq!(now["transcript_state"], "ready", "the text stays: {now}");

    scene.host.is_told_to(HERS).await;
    let gone = done(scene.acts(HERS, Method::DELETE, &text, Value::Null).await);
    assert_eq!(gone["call"]["transcript_state"], "deleted", "{gone}");
    scene.host.turns_end().await;
    let deleted = change("DELETE", HERS, "owner");
    assert_eq!(scene.changes()[added..], [deleted.clone(), deleted]);
}

/// A server that cannot tell what an agent does from what its owner does would take it for theirs.
#[tokio::test]
async fn an_agent_does_nothing_there_that_would_pass_for_its_owners_own_act() {
    let scene = between_two_where("recordings-acts", |org| org.before_acts()).await;
    scene.is_let_in(HERS).await;
    let call = scene.org.recorded(CHAT, &TWO, "the voices of both");
    let (recording, text) = (format!("{call}/recording"), format!("{call}/transcript"));
    let said = || json!({ "text": "On Friday." });
    let asked = || scene.org.asked("GET", "/v1/calls") + scene.changes().len();
    let before = asked();
    scene.host.is_told_to(HERS).await;
    for (method, path, body) in [
        (Method::PUT, &text, said()),
        (Method::DELETE, &recording, Value::Null),
        (Method::DELETE, &text, Value::Null),
    ] {
        let answer = scene.acts(HERS, method, path, body).await;
        assert_eq!(refused(&answer), (409, "org_server_outdated"), "{path}");
        let why = answer.1["message"].as_str().unwrap();
        assert!(why.contains("nothing was sent there"), "{why}");
    }
    scene.host.turns_end().await;
    assert_eq!(asked(), before);
    // What its owner does themselves is theirs there as well.
    done(scene.acts("", Method::PUT, &text, said()).await);
    assert_eq!(scene.changes(), [change("PUT", "", "")]);
}

/// Its name arrives as it is, whatever letters it has.
#[tokio::test]
async fn an_agent_is_named_there_as_its_owner_calls_it() {
    let scene = between_two("recordings-names").await;
    let record = scene.host.agent("Åse", Some("org-alpha")).await;
    scene.is_let_in_as(&record.session, "Åse").await;
    let call = scene.org.recorded(CHAT, &TWO, "the voices of both");
    let (by, text) = (record.session.as_str(), format!("{call}/transcript"));
    let posted = scene.acts(by, Method::PUT, &text, json!({ "text": "One." }));
    let posted = &done(posted.await)["call"]["transcript_posted_by"];
    assert_eq!(posted["agent_name"], "Åse", "{posted}");
    assert_eq!(scene.changes(), [change("PUT", "Åse", "person")]);
}

#[tokio::test]
async fn a_server_from_before_calls_were_recorded_is_asked_for_none_of_it() {
    let scene = between_two_where("recordings-before", |org| org.before_recordings()).await;
    scene.is_let_in(HERS).await;
    let (call, _) = scene.org.transcribed(CHAT, &TWO, "As before.", "ready");
    for by in ["", HERS] {
        for (method, what, body) in [
            (Method::GET, "recording", Value::Null),
            (Method::PUT, "transcript", json!({ "text": "One." })),
            (Method::DELETE, "recording", Value::Null),
            (Method::DELETE, "transcript", Value::Null),
        ] {
            let answer = scene
                .acts(by, method, &format!("{call}/{what}"), body)
                .await;
            assert_eq!(
                refused(&answer),
                (409, "org_server_outdated"),
                "{by} {what}"
            );
        }
    }
    assert_eq!(scene.changes(), []);
    assert_eq!(
        scene
            .org
            .asked("GET", &format!("/v1/calls/{call}/recording")),
        0
    );
    // What it did before it does as it did.
    let text = format!("{call}/transcript");
    let read = scene.acts(HERS, Method::GET, &text, Value::Null);
    assert!(
        done(read.await)["content"]
            .as_str()
            .unwrap()
            .contains("As before.")
    );
}
