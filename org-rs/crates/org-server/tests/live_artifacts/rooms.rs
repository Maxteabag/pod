//! A room's own stream. Its `id` stays the place among the room's messages.
use super::*;
use futures_util::FutureExt;
use std::time::Duration;
use tokio::time::{sleep, timeout};

fn stream_of(room: &str) -> String {
    format!("/v1/rooms/{room}/events")
}

#[tokio::test]
async fn a_change_to_what_was_made_in_a_room_is_told_there() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let mut events = org.listen(&stream_of(&room), &bob, "").await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    let elsewhere = org.publish(&alice, json!({})).await;

    let seq = org.say(&alice, &room, "here is the plan").await;
    org.change(&alice, &elsewhere, json!({"content":"two"}))
        .await;
    let changed = org.change(&alice, &linked, json!({"content":"two"})).await;
    let later = org.say(&alice, &room, "and now it is better").await;

    assert_eq!(events.next("message").await.id, seq.to_string());
    let event = events.next("artifact_updated").await;
    assert_eq!(event.id, seq.to_string());
    assert_eq!(
        event.data,
        json!({
            "artifact_id": linked["id"], "org_id": org.state.org_id, "revision": 2,
            "restored_from": null, "updated_at": changed["updated_at"], "updated_by": alice.id,
            "updated_by_agent": null, "title": "Plan", "artifact_kind": null,
            "version_label": null, "content_type": "text/markdown", "media_id": null,
            "sha256": changed["sha256"], "source_room_id": room,
        })
    );
    assert_eq!(events.next("message").await.id, later.to_string());
}

/// An app can take an event that it does not know for another one: the first ones for Android show
/// a change as a message without words. Those for the iPhone and the desktop do not say what they
/// know, and get it all the same.
#[tokio::test]
async fn an_app_is_told_of_what_it_knows() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let plan = org.publish(&alice, json!({"source_room_id":room})).await;
    org.change(&alice, &plan, json!({"content":"two"})).await;
    org.say(&alice, &room, "here is the plan").await;
    let open = |app: &str, knows: &str| {
        let head = request("GET", &(stream_of(&room) + knows), &bob);
        let head = head.header("user-agent", app).header("last-event-id", "0");
        org.stream(head)
    };
    let android = "okhttp/5.5.1";
    let mut first = open(android, "").await;
    let mut others = [
        open(android, "?knows=not-yet-made,artifact_updated").await,
        open("ClarpNative/1 CFNetwork/3860.100.1 Darwin/25.0.0", "").await,
        open("ClarpNativeDesktop/0.1", "").await,
    ];

    first.next("message").await;
    for events in &mut others {
        let missed = events.next("artifact_updated").await;
        assert_eq!(missed.data["revision"], 2);
        events.next("message").await;
    }
    org.change(&alice, &plan, json!({"content":"three"})).await;
    let stop = format!("/v1/rooms/{room}/stop");
    org.call("POST", &stop, &alice, Value::Null, 200).await;
    first.next("room-stopped").await;
    for events in &mut others {
        let live = events.next("artifact_updated").await;
        assert_eq!(live.data["revision"], 3);
        events.next("room-stopped").await;
    }
}

/// What is put together with another change is stored also when whoever sent it hangs up meanwhile.
#[tokio::test]
async fn a_change_is_told_there_after_its_sender_has_gone() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let plan = json!({"content":"one\n\ntwo\n","source_room_id":room});
    let plan = org.publish(&alice, plan).await;
    org.change(&alice, &plan, json!({"content":"one\n\n2\n"}))
        .await;
    let mut events = org.listen(&stream_of(&room), &bob, "").await;
    assert!(events.event().now_or_never().is_none(), "nothing yet");

    let mine = json!({"content":"1\n\ntwo\n","expected_revision":1,"on_conflict":"merge"});
    let change = with_json(request("PUT", &path_of(&plan), &alice), mine.to_string());
    let mut change = Box::pin(org.ask(change));
    // That gets it under way, and nobody asks for the answer any more.
    let _ = (&mut change).now_or_never();
    let stored = async {
        while org.get(&path_of(&plan), &bob).await["revision"] != 3 {
            sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(Duration::from_secs(20), stored).await.unwrap();
    drop(change);

    let event = events.next("artifact_updated").await;
    assert_eq!(event.data["revision"], 3);
}

#[tokio::test]
async fn a_room_does_not_tell_a_guest_of_what_it_may_not_read() {
    let org = Org::memory();
    let alice = org.member("alice");
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    let room = org.room(&alice, &[], &[&guest]).await;
    let mut events = org.listen(&stream_of(&room), &guest, "").await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    org.change(&alice, &linked, json!({"content":"two"})).await;
    org.say(&alice, &room, "not for you").await;
    events.next("message").await;
    org.grant(&alice, &linked, &guest).await;
    org.change(&alice, &linked, json!({"content":"three"}))
        .await;
    let event = events.next("artifact_updated").await;
    assert_eq!(event.data["revision"], 3);
}

#[tokio::test]
async fn a_change_missed_while_away_is_told_in_its_place() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    org.change(&alice, &linked, json!({"content":"two"})).await;
    let mut events = org.listen(&stream_of(&room), &bob, "").await;
    let seen = org.say(&alice, &room, "first").await;
    events.next("message").await;
    drop(events);

    org.change(&alice, &linked, json!({"content":"three"}))
        .await;
    let next = org.say(&alice, &room, "second").await;
    org.change(&alice, &linked, json!({"content":"four"})).await;

    let mut events = org.listen(&stream_of(&room), &bob, &seen.to_string()).await;
    let update = events.next("artifact_updated").await;
    assert_eq!(
        (update.data["revision"].as_i64(), update.id),
        (Some(3), seen.to_string())
    );
    assert_eq!(events.next("message").await.id, next.to_string());
    let update = events.next("artifact_updated").await;
    assert_eq!(
        (update.data["revision"].as_i64(), update.id),
        (Some(4), next.to_string())
    );

    // From the beginning, what came before the first message is told before it.
    let mut whole = org.listen(&stream_of(&room), &bob, "0").await;
    for (event, revision) in [
        ("artifact_updated", Some(2)),
        ("message", None),
        ("artifact_updated", Some(3)),
        ("message", None),
        ("artifact_updated", Some(4)),
    ] {
        let frame = whole.next(event).await;
        assert_eq!(frame.data["revision"].as_i64(), revision);
    }
}

/// More than the queue of a subscriber holds, and more than one page of the history.
#[tokio::test]
async fn a_slow_reader_misses_neither_messages_nor_changes() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    let mut events = org.listen(&stream_of(&room), &bob, "").await;
    let mut expected = Vec::new();
    for n in 0..1300 {
        if n % 2 == 0 {
            expected.push(json!(org.say(&alice, &room, "more").await));
        } else {
            let revision = expected.len() / 2 + 2;
            let change = json!({"content":n.to_string(),"expected_revision":revision - 1});
            org.call("PUT", &path_of(&linked), &alice, change, 200)
                .await;
            expected.push(json!({"revision": revision}));
        }
    }
    for next in expected {
        if next.is_number() {
            assert_eq!(events.next("message").await.data["seq"], next);
        } else {
            let event = events.next("artifact_updated").await;
            assert_eq!(event.data["revision"], next["revision"]);
        }
    }
}

/// What a reader missed is read in pages, and one of messages can end long before one of changes,
/// or after it.
#[tokio::test]
async fn neither_messages_nor_changes_run_ahead_of_the_other() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    let long = "x".repeat(1_500_000);
    let (mut happened, mut revision) = (Vec::new(), 1);
    // Four messages are too long for one page, and 501 changes are too many.
    for (messages, changes) in [(4, 1), (1, 501), (1, 0)] {
        for _ in 0..messages {
            let seq = org.say(&alice, &room, &long).await;
            happened.push(format!("message {seq}"));
        }
        for _ in 0..changes {
            let change = json!({"content":revision.to_string(),"expected_revision":revision});
            org.call("PUT", &path_of(&linked), &alice, change, 200)
                .await;
            revision += 1;
            happened.push(format!("artifact_updated {revision}"));
        }
    }
    let mut events = org.listen(&stream_of(&room), &bob, "0").await;
    for next in happened {
        let frame = events.event().await.expect("the stream ended");
        let number = match frame.event.as_str() {
            "message" => &frame.data["seq"],
            _ => &frame.data["revision"],
        };
        assert_eq!(format!("{} {number}", frame.event), next);
    }
}

/// A room from before there was a log of what happened in it.
#[tokio::test]
async fn an_older_room_keeps_its_history() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    for body in ["one", "two"] {
        org.say(&alice, &room, body).await;
    }
    org.sql("DELETE FROM org_events");
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    org.change(&alice, &linked, json!({"content":"two"})).await;
    org.say(&alice, &room, "three").await;
    for (place, messages) in [("0", vec!["one", "two"]), ("1", vec!["two"])] {
        let mut events = org.listen(&stream_of(&room), &bob, place).await;
        for body in messages {
            assert_eq!(events.next("message").await.data["body"], body);
        }
        events.next("artifact_updated").await;
        assert_eq!(events.next("message").await.data["body"], "three");
    }
}

/// An older server ran on the same data for a while, and logged none of the messages it took.
#[tokio::test]
async fn messages_missing_from_the_log_stay_in_their_order() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let linked = org.publish(&alice, json!({"source_room_id":room})).await;
    org.say(&alice, &room, "one").await;
    org.change(&alice, &linked, json!({"content":"two"})).await;
    for body in ["two", "three", "four"] {
        org.say(&alice, &room, body).await;
    }
    org.sql("DELETE FROM org_events WHERE message_seq IN (3, 4)");
    org.change(&alice, &linked, json!({"content":"three"}))
        .await;
    let mut events = org.listen(&stream_of(&room), &bob, "0").await;
    assert_eq!(events.next("message").await.id, "1");
    events.next("artifact_updated").await;
    for seq in ["2", "3", "4"] {
        assert_eq!(events.next("message").await.id, seq);
    }
    let event = events.next("artifact_updated").await;
    assert_eq!(event.data["revision"], 3);
}
