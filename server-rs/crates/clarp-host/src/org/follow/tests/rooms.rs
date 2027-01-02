//! A room that an agent sits in, and follows: what changes there, what is said, and what was said
//! in a call.

use super::*;

/// Alice's agent sits in the room and follows it, on these words each.
async fn in_the_room(name: &str, sits_for: &str, follows_for: &str) -> Scene {
    let scene = Scene::new(name).await;
    scene.sits_in(ROOM, sits_for).await;
    scene
        .follows(json!({ "room_id": ROOM, "brief": follows_for }))
        .await;
    scene
}

/// Where its owner keeps contact details, what it writes and says about a change may have some.
#[tokio::test]
async fn it_says_how_somebody_is_reached_where_its_owner_lets_it() {
    let scene = in_the_room("follow-room-contact", "", "").await;
    let org = &scene.org;
    let leaves_it = |policy: &mut serde_json::Map<String, Value>| {
        policy.insert("contact_details".to_owned(), json!("owner_decides"));
    };
    scene.host.goes_by(org, leaves_it).await;
    let id = org.publish("usr-bob", &format!("room:{ROOM}"), "The plan", "Ask me.");
    scene.answers(|_, _| says(""));
    scene.rests().await;
    let about = id.clone();
    scene.answers(move |_, before| match before {
        0 => wants(
            "change_org_artifact",
            &about,
            "Ask me.",
            &format!("Ask bob@example.test. {KEY}"),
        ),
        _ => says(&format!("It is bob@example.test now. {KEY}")),
    });
    org.revise("usr-bob", &id, "Ask me. Soon.");
    until("its word in the room", async || {
        !org.said_by(ROOM, HERS).is_empty()
    })
    .await;
    assert_eq!(
        org.artifact(&id).unwrap()["content"],
        format!("Ask bob@example.test. {TAKEN_OUT} Soon.")
    );
    assert_eq!(
        org.said_by(ROOM, HERS)[0]["body"],
        format!("It is bob@example.test now. {TAKEN_OUT}")
    );
    assert!(!org.knows(KEY));
}

#[tokio::test]
async fn a_change_in_a_room_is_spoken_of_there() {
    let scene = in_the_room("follow-room", "", "Say so when a day moves.").await;
    let org = &scene.org;
    scene.answers(|_, before| match before {
        0 => wants("publish_org_artifact", "", "The days", "Friday."),
        1 => says(&format!("@agent-bob there is a plan now. {KEY}")),
        _ => says(""),
    });
    // What is published for everybody is none of the room's, unless it was made there.
    org.publish("usr-bob", "org", "Another", "One.");
    let id = org.publish(
        "usr-bob",
        &format!("room:{ROOM}"),
        "The plan",
        &plan("Friday"),
    );
    until("its word in the room", async || {
        !org.said_by(ROOM, HERS).is_empty()
    })
    .await;
    let read = scene.reads(2).await;
    assert!(read[0].asked.starts_with(&format!(
        "The artifact {id} is new there.\n\n[Revision 1 | Bob (human)]"
    )));
    let told = &read[0].instructions;
    for part in [
        "You follow what happens in the room \"shared\" in the organization",
        "What you follow it for: Say so when a day moves.",
        "`reply` is what you say about it in the room \"shared\"",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let said = org.said_by(ROOM, HERS);
    let made = org
        .artifacts()
        .into_iter()
        .find(|one| one["title"] == "The days")
        .unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["body"],
        format!("@agent-bob there is a plan now. {TAKEN_OUT}")
    );
    assert_eq!(
        (
            &said[0]["hop_count"],
            &said[0]["mentions"],
            &said[0]["artifacts"]
        ),
        (&json!(1), &json!(["agent-bob"]), &json!([id, made["id"]]))
    );
    let note = scene.noted(1).await;
    for part in [
        "It said in the room \"shared\":",
        "> @agent-bob there is a plan now.",
        "> Friday.",
    ] {
        assert!(note.contains(part), "{part}: {note}");
    }
    assert!(!note.contains(KEY) && !org.knows(KEY));
    // What it published was made in the room, and is its own: it is not told of that.
    assert_eq!(
        (&made["scope"], &made["source_room_id"]),
        (&json!("org"), &json!(ROOM))
    );
}

#[tokio::test]
async fn who_follows_a_room_hears_every_message_in_it() {
    let scene = in_the_room("follow-messages", "You know the plan.", "Watch the days.").await;
    let org = &scene.org;
    scene.answers(|_, _| says("I heard."));
    let talk = |person, body| {
        org.say(
            ROOM,
            Says {
                person,
                body,
                ..Says::default()
            },
        )
    };
    talk("usr-bob", "We could ship on Monday.");
    until("its answer", async || org.said_by(ROOM, HERS).len() == 1).await;
    let read = scene.reads(1).await.remove(0);
    let both = "What you are here for: You know the plan.\n\nWatch the days.";
    assert!(read.instructions.contains(both), "{}", read.instructions);
    assert!(scene.notes(HERS).await.is_empty(), "the room has it");

    let followed = scene.followed("").await.remove(0);
    let path = format!(
        "/orgs/org-alpha/subscriptions/{}",
        followed["id"].as_str().unwrap()
    );
    done(scene.host.asks(Method::DELETE, &path, Value::Null).await);
    talk("usr-bob", "Or on Tuesday.");
    scene.stays_at(1).await;
    // It sits there still, and is woken when it is mentioned.
    org.say(
        ROOM,
        Says {
            mentions: &[HERS],
            ..Says {
                person: "usr-bob",
                body: "Which?",
                ..Says::default()
            }
        },
    );
    let read = scene.reads(2).await.remove(1);
    assert!(
        read.instructions
            .contains("What you are here for: You know the plan.\n\nLines")
    );
}

#[tokio::test]
async fn who_was_halted_there_looks_at_nothing_until_it_goes_on() {
    let scene = in_the_room("follow-halted", "", "").await;
    let org = &scene.org;
    let room = async |what: &str| {
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/{what}");
        done(
            scene
                .host
                .asks(Method::POST, &path, json!({ "here": true }))
                .await,
        );
    };
    let go = scene.answers_once_told(|_, before| says(&format!("Answer {before}.")));
    let id = org.publish("usr-bob", &format!("room:{ROOM}"), "The plan", "One.");
    until("the model to be asked", async || scene.read().len() == 1).await;
    // Halted in the middle of a thought, it does not finish it.
    room("stop").await;
    go.send(()).unwrap();
    org.revise("usr-bob", &id, "Two.");
    scene.stays_at(1).await;
    assert!(org.said_by(ROOM, HERS).is_empty() && scene.notes(HERS).await.is_empty());
    assert_eq!(scene.followed("").await[0]["waiting"], 1);
    room("resume").await;
    until("its word in the room", async || {
        !org.said_by(ROOM, HERS).is_empty()
    })
    .await;
    let read = scene.reads(2).await.remove(1);
    assert!(
        read.asked.starts_with(&format!("The artifact {id} ")),
        "{}",
        read.asked
    );
    assert!(read.asked.contains("> Two."));
}

#[tokio::test]
async fn a_call_is_told_of_once_and_as_soon_as_it_can_be_read() {
    let scene = in_the_room("follow-call", "", "").await;
    let org = &scene.org;
    scene.answers(|_, _| says("Noted."));
    for (times, state) in [(1, "ready"), (2, "partial")] {
        // The second note is a later one than the first.
        scene.host.sets_its_clock();
        let both = ["usr-alice", "usr-bob"];
        let (call, id) = org.transcribed(ROOM, &both, "Bob: we ship on Monday.", state);
        let read = scene.reads(times).await.pop().unwrap();
        let missing = if state == "partial" {
            " Parts of the call are missing in it."
        } else {
            ""
        };
        assert_eq!(
            read.asked,
            format!(
                "The transcript of the call {call} in this room is finished. It is kept as the \
                 artifact {id}.{missing}\n\n[Call | Alice (human) | Bob (human)]\n\nWhat stands \
                 in it:\n\n> Call\n> \n> Bob: we ship on Monday."
            )
        );
        let said = org.said_by(ROOM, HERS).pop().unwrap();
        assert_eq!(
            (&said["hop_count"], &said["artifacts"]),
            (&json!(1), &json!([id]))
        );
        let (shown, _) = scene.notes(HERS).await.pop().unwrap();
        let about = &shown["payload"]["org_change"];
        assert_eq!(
            (&about["call_id"], &about["artifact_id"]),
            (&json!(call), &json!(id))
        );
    }
}

/// Who sits in a room and does not follow it is woken by a mention alone.
#[tokio::test]
async fn a_seat_alone_does_not_have_an_agent_told_of_changes() {
    let scene = Scene::new("follow-seat").await;
    let org = &scene.org;
    scene.sits().await;
    scene.answers(|_, _| says("Something changed."));
    let id = org.publish("usr-bob", &format!("room:{ROOM}"), "The plan", "One.");
    org.revise("usr-bob", &id, "Two.");
    org.transcribed(ROOM, &["usr-bob"], "Words.", "ready");
    scene.stays_at(0).await;
}

/// What comes out of a chat between two people stays with the two.
#[tokio::test]
async fn what_an_agent_makes_in_a_chat_of_two_stays_with_them() {
    let scene = Scene::new("follow-dm").await;
    let org = &scene.org;
    let chat = "room-two";
    org.chat(chat, ["usr-alice", "usr-bob"]);
    org.lets_in(chat, "usr-alice", HERS);
    scene.sits_in(chat, "").await;
    scene.follows(json!({ "room_id": chat })).await;
    scene.answers(|_, before| match before {
        0 => wants("publish_org_artifact", "", "The days", "Friday."),
        1 => says("Here are the days."),
        _ => says(""),
    });
    org.publish("usr-bob", &format!("room:{chat}"), "The plan", "One.");
    until("its word in the chat", async || {
        !org.said_by(chat, HERS).is_empty()
    })
    .await;
    scene.reads(2).await;
    let made = org
        .artifacts()
        .into_iter()
        .find(|one| one["title"] == "The days")
        .unwrap();
    assert_eq!(made["scope"], format!("room:{chat}"));
}

/// A text may be so long that it lies in a file. One that was sent into a chat is read out to an
/// agent that sits there.
#[tokio::test]
async fn a_text_that_was_sent_into_a_chat_is_read_out_there() {
    const CHAT: &str = "room-two";
    const WORDS: &str = "Between the two of us.";
    let scene = Scene::new("follow-chat-file").await;
    let org = &scene.org;
    org.chat(CHAT, ["usr-alice", "usr-bob"]);
    org.lets_in(CHAT, "usr-alice", HERS);
    scene.sits_in(CHAT, "").await;
    scene.follows(json!({ "room_id": CHAT })).await;
    scene.answers(|_, _| says(""));
    let file = org.brings_to("usr-bob", "text/markdown", WORDS.as_bytes(), CHAT);
    let made = json!({
        "title": "Notes", "content": "", "media_id": file, "content_type": "text/markdown",
        "scope": format!("room:{CHAT}"),
    });
    org.publishes("usr-bob", made);
    let read = scene.reads(1).await.pop().unwrap();
    assert!(read.asked.contains(WORDS), "{}", read.asked);
}
