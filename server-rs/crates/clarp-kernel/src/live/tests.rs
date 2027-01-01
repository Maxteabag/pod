#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn multi_op_apply_event_rolls_back_atomically_on_bad_rev() {
    let mut view = View::new();
    view.apply_snapshot(&json!({
        "epoch": "e1", "lseq": 1, "activity": idle(),
        "turn": {"turn_id": "t1", "status": "running"},
        "items": [{"id": "m1", "kind": "message", "rev": 1, "ordinal": 1, "text": "hello"}],
    }));
    let before = view.clone();
    // Op 1 is valid (rev 2), op 2 has a stale rev (rev 2 instead of 3): view stays untouched.
    let effects = view.apply_event(&json!({
        "epoch": "e1", "lseq": 2,
        "ops": [
            {"op": "append", "id": "m1", "rev": 2, "field": "text", "chunk": " world"},
            {"op": "append", "id": "m1", "rev": 2, "field": "text", "chunk": "!"},
        ],
    }));
    assert_eq!(effects, vec![FETCH_LIVE]);
    assert!(view.awaiting_snapshot());
    assert_eq!(view.lseq(), before.lseq());
    assert_eq!(view.item("m1"), before.item("m1"));
}

#[test]
fn streaming_message_and_reasoning_stay_in_lockstep_with_client_view() {
    let mut hub = Hub::new("e1", "agent-1", "claire");
    let mut client = View::new();
    let mut events = Vec::new();
    events.extend(hub.begin_turn("claire", "c1", "t1", Some(100), "user", 100));
    client.apply_snapshot(&json!({
        "epoch": "e1", "lseq": 0, "activity": idle(), "turn": null, "items": [],
    }));
    let mut text = String::new();
    for (i, word) in ["**Plan**\n", "step 1 ", "step 2 ", "step 3"]
        .iter()
        .enumerate()
    {
        text.push_str(word);
        let now = 110 + (i as i64) * 50;
        events.extend(hub.reasoning_text("r1", &text, Some("t1"), now));
    }
    let mut reply = String::new();
    for (i, chunk) in ["Hello", ", ", "world", "!"].iter().enumerate() {
        reply.push_str(chunk);
        let now = 400 + (i as i64) * 40;
        events.extend(hub.message_text("m1", &reply, (None, None), Some("t1"), now));
    }
    events.extend(hub.fire(1000));
    for event in &events {
        assert!(client.apply_event(event).is_empty(), "{event}");
    }
    let (snap, extra) = hub.snapshot(1000).unwrap();
    assert!(extra.is_empty());
    let mut from_snap = View::new();
    from_snap.apply_snapshot(&snap);
    assert_eq!(client, from_snap);
    assert_eq!(client.item("r1").unwrap()["title"], json!("Plan"));
    assert_eq!(client.item("m1").unwrap()["text"], json!("Hello, world!"));
}

#[test]
fn a_possible_acknowledgement_waits_until_it_is_a_sentence() {
    let mut hub = Hub::new("epoch", "agent", "session").growing();
    hub.begin_turn("session", "conv", "turn", None, "user", 1);
    let message = |text: &str| Glimpse::Message {
        id: "m".into(),
        text: text.into(),
        row: Some("answer".into()),
    };
    for end in 1..=crate::heartbeat::OK.len() {
        let text = &crate::heartbeat::OK[..end];
        let events = hub.show(&message(text), Some("turn"), 10);
        let (snapshot, flushed) = hub.snapshot(100).unwrap();
        assert!(events.is_empty() && flushed.is_empty(), "{events:?} {flushed:?}");
        assert_eq!(snapshot["items"], json!([]));
    }
    let sentence = "HEARTBEAT_OK means the check found no work.";
    hub.show(&message(sentence), Some("turn"), 120);
    hub.end_turn("completed", None, 130);
    assert_eq!(hub.snapshot(140).unwrap().0["items"][0]["text"], sentence);
}
