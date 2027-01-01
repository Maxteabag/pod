//! What a room can cost whose agent sits in it, and how much of it is read to follow it.

use std::sync::mpsc;

use super::*;

#[tokio::test]
async fn one_person_does_not_have_an_agent_answer_without_end() {
    let scene = Scene::new("rooms-flood").await;
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, before| {
        if before == 0 {
            let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        }
        says(&format!("Answer {}.", before + 1))
    });
    scene.bob("@agent-alice question 0?");
    until("the model to be asked", async || !scene.read().is_empty()).await;
    for at in 1..=40 {
        scene.bob(&format!("@agent-alice question {at}?"));
    }
    let left_out = "an older question of theirs gave way to a newer one".to_string();
    until("the last question to be heard", async || {
        let record = scene
            .host
            .asks(Method::GET, "/orgs/org-alpha/shield", Value::Null)
            .await;
        let record = done(record)["record"].clone();
        // One entry for all of them: a flood does not wash the rest out of the record.
        record.as_array().unwrap().iter().any(|entry| {
            (&entry["kind"], &entry["detail"]) == (&json!("too_many"), &json!(left_out))
                && entry["from"] == "Bob (human)"
                && entry["again"] == 36
        })
    })
    .await;
    go.send(()).unwrap();
    // The one under way, and the last three of his: the newest of all is among them.
    scene.answered(4).await;
    scene.stays_at(4).await;
    let read = scene.read();
    assert_eq!(read.len(), 4);
    assert!(read[3].asked.contains(
        "The message you answer:\n\n[Room: shared | Bob (human)]\n> @agent-alice question 40?"
    ));
    assert!(
        read[3].asked.contains("question 30?"),
        "it is shown what gave way"
    );
}

#[tokio::test]
async fn a_long_room_is_followed_from_its_end() {
    let scene = Scene::new("rooms-long").await;
    scene.answers(|_, _| says("Here."));
    let stream = format!("/v1/rooms/{ROOM}/events");
    until("the room to be followed", async || {
        scene.org.asked("GET", &stream) > 0
    })
    .await;
    let talk = |body: String| {
        let word = Says {
            mentions: &[],
            ..from_bob(&body)
        };
        scene.org.say(ROOM, word)
    };
    let first = talk("message 0".to_string());
    for at in 1..=600 {
        talk(format!("message {at}"));
    }
    let history = format!("/v1/rooms/{ROOM}/history");
    let pages = || scene.org.asked("GET", &history);
    let shown = async |query: &str| {
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/history{query}");
        let said = done(scene.host.asks(Method::GET, &path, Value::Null).await);
        let messages = said["messages"].as_array().unwrap().iter();
        let text = |message: &Value| message["text"].as_str().unwrap().to_owned();
        let last = |text: String| text.rsplit(' ').next().unwrap().to_owned();
        messages
            .map(|message| last(text(message)))
            .collect::<Vec<_>>()
    };
    let answer_to_the_first = async || {
        let id = first["id"].as_str().unwrap();
        let line = ["send", "--text", "As I said.", "--reply-to", id];
        scene.org_room(HERS, &line).await
    };

    let before = pages();
    assert_eq!(shown("?limit=3").await, ["598", "599", "600"]);
    assert_eq!(pages(), before + 1, "one page, and not the whole room");
    assert_eq!(shown("?after_seq=598&limit=2").await.len(), 2);
    let before = pages();
    assert_eq!(answer_to_the_first().await.exit, 0);
    assert_eq!(pages(), before + 2, "the newest 500, and those before");

    // A server from before that is read from the front, to the same end.
    scene.org.older();
    assert_eq!(shown("?limit=3").await.last().unwrap(), "said.");
    assert_eq!(answer_to_the_first().await.exit, 0);
    scene.org.cut();
    scene.bob("@agent-alice what was the last number?");
    scene.answered(3).await;
    let read = scene.read();
    assert!(read[0].asked.contains("message 600") && !read[0].asked.contains("message 500"));
}

/// What was put into a room comes before what there is for everybody, however old it is, and what a
/// search leaves out is counted.
#[tokio::test]
async fn a_search_in_a_turn_finds_what_the_room_has_among_much_else() {
    let scene = Scene::new("rooms-search").await;
    let org = &scene.org;
    let own = org.publish("usr-bob", &format!("room:{ROOM}"), "The plan", "As agreed.");
    for at in 0..110 {
        org.publish(
            "usr-bob",
            "org",
            &format!("The plan of team {at}."),
            "Theirs.",
        );
    }
    scene.answers(|_, before| match before {
        0 => wants("search_org_artifacts", "plan", "", ""),
        _ => says("I found it."),
    });
    scene.bob("@agent-alice where is our plan?");
    scene.answered(1).await;
    let read = scene.read();
    let told = &read[0].instructions;
    assert!(
        told.contains("what was put into this room: files, artifacts, and what was said in calls"),
        "{told}"
    );
    let (_, found) = read[1]
        .asked
        .split_once("[search_org_artifacts]\n")
        .unwrap();
    assert!(
        found.starts_with(&format!("> {own}: The plan ()\n")),
        "{found}"
    );
    assert_eq!(found.matches("The plan of team").count(), 99, "{found}");
    let left_out = "\n(11 more were found. Other words may find fewer.)";
    assert!(found.contains(left_out), "{found}");
}
