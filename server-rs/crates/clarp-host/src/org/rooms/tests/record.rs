//! Who reads what happened in a chat between two people: its owner all of it, and of the agents
//! those that sit there, each from where on it was let in.

use super::two::{CHAT, LATE, OUTSIDE, between_two, to};
use super::*;

impl Scene {
    /// What `by` reads in the record of what was tried, and the owner (`""`) does.
    async fn reads_of_it(&self, by: &str) -> Vec<Value> {
        let path = "/orgs/org-alpha/shield";
        let told = self.by(by, Method::GET, path, Value::Null).await;
        done(told)["record"].as_array().unwrap().clone()
    }

    /// Once the owner reads this much of this there.
    async fn is_recorded(&self, what: &str, count: usize) -> Value {
        let about = async || {
            let mut all = self.reads_of_it("").await;
            all.retain(|entry| entry.to_string().contains(what));
            all
        };
        until("the record", async || about().await.len() >= count).await;
        let mut about = about().await;
        assert_eq!(about.len(), count, "{about:?}");
        about.pop().unwrap()
    }
}

fn says_of(record: &[Value], what: &str) -> bool {
    json!(record).to_string().contains(what)
}

/// Where an agent follows an artifact of a chat and not the chat, who changed it is the chat's all
/// the same.
#[tokio::test]
async fn who_changed_what_in_a_chat_is_read_by_those_who_sit_there() {
    let scene = between_two("record-changed").await;
    let org = &scene.org;
    scene.is_let_in(HERS).await;
    let id = org.publish("usr-bob", &format!("room:{CHAT}"), "The plan", "Friday.");
    scene.answers(|_, _| says("The day moved."));
    let follows = json!({ "artifact_id": id, "session": HERS, "brief": "Watch the day." });
    let path = "/orgs/org-alpha/subscriptions";
    done(scene.by("", Method::POST, path, follows).await);
    org.revise("usr-bob", &id, "Monday.");
    let entry = scene.is_recorded(&id, 1).await;
    assert_eq!(
        (&entry["kind"], &entry["room_id"]),
        (&json!("answered"), &json!(CHAT))
    );
    assert_eq!(entry["made_at_ms"], Value::Null, "{entry}");
    assert!(says_of(&scene.reads_of_it(HERS).await, &id));
    assert!(!says_of(&scene.reads_of_it(OUTSIDE).await, &id));

    // One that reads the chat from here on is told of what is changed from here on.
    scene.is_let_in(LATE).await;
    assert!(!says_of(&scene.reads_of_it(LATE).await, &id));
    org.revise("usr-bob", &id, "Tuesday.");
    until("the next change to be read", async || {
        says_of(&scene.reads_of_it(LATE).await, &id)
    })
    .await;
    assert!(!says_of(&scene.reads_of_it(OUTSIDE).await, &id));
}

#[tokio::test]
async fn who_wrote_in_a_chat_is_read_by_an_agent_from_where_it_was_let_in() {
    let scene = between_two("record-wrote").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    org.lets_in_from(CHAT, "usr-alice", HERS, &org.host_of("usr-alice"), "all");
    done(scene.sits_between(HERS).await);
    let asks = || {
        let asked = org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
        asked["id"].as_str().unwrap().to_owned()
    };
    let before = asks();
    scene.is_recorded(&before, 1).await;
    scene.is_let_in(LATE).await;
    let after = asks();
    scene.is_recorded(&after, 1).await;
    for (by, reads) in [
        ("", [true, true]),
        (HERS, [true, true]),
        (LATE, [false, true]),
        (OUTSIDE, [false, false]),
    ] {
        let record = scene.reads_of_it(by).await;
        let read = [&before, &after].map(|id| says_of(&record, id));
        assert_eq!(read, reads, "{by}: {record:?}");
    }
}
