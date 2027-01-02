//! Supply replies directly so a cache read can complete in either order.
use super::*;
use clarp_core::settings::Settings;

fn with_queue() -> Engine {
    let mut e = Engine::new(
        crate::Config {
            base_url: "http://127.0.0.1:1".into(),
            token: "test".into(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        },
        || {},
    )
    .unwrap();
    e.queue.session = "rachel".into();
    e.queue.items = vec![
        json!({"queue_id":"q1","text":"old"}),
        json!({"queue_id":"q2","text":"other"}),
    ];
    e
}

fn editing() -> Engine {
    let mut e = with_queue();
    e.update_queued_turn("q1", "  saved  ");
    e
}

#[test]
fn stale_action_replies_cannot_switch_the_visible_queue_owner() {
    let mut e = editing();
    let tag = e.queue.action_sessions.keys().next().unwrap().clone();
    e.note_queue_host("@studio/mike");
    assert_eq!(e.turn_queue_session(), "@studio/mike");
    e.queue_json(&tag, &Object::new());
    assert_eq!(e.turn_queue_session(), "@studio/mike");
    e.lifecycle_event("queue-updated", "rachel");
    assert_eq!(e.turn_queue_session(), "@studio/mike");
}

#[test]
fn only_the_saving_id_waits_before_a_send() {
    let mut e = editing();
    e.send_queued_turn("q1");
    assert!(e.queue.sends.is_empty());
    e.send_queued_turn("q2");
    assert_eq!(e.queue.sends.len(), 1);
}

#[test]
fn a_delayed_takeover_read_cannot_send_an_in_flight_edit() {
    let mut e = editing();
    e.queue.steer = true;
    let tag = e.chip_step("rachel", ChipStep::ReadForTakeOver);
    e.queue_json(
        &tag,
        json!({"items":[{"queue_id":"q1","text":"old"}]})
            .as_object()
            .unwrap(),
    );
    assert!(e.queue.chip_actions.is_empty());
}

#[test]
fn a_failed_reload_keeps_the_last_acknowledged_text() {
    let mut e = editing();
    e.queue.items[0]["edit_text"] = json!("replacement");
    e.queue.items[0]["edit_note"] = json!("original");
    assert_eq!(e.queued_text("q1"), "replacement");
    let tag = e.queue.action_sessions.keys().next().unwrap().clone();
    e.queue_json(&tag, &Object::new());
    let reload = format!("turn-queue:{}:rachel", e.queue.generation);
    e.queue_failure(&reload, "offline", 503);
    assert_eq!(e.turn_queue("rachel")[0]["text"], "saved");
    assert_eq!(e.queued_text("q1"), "saved");
    assert!(e.turn_queue("rachel")[0].get("edit_note").is_none());
    assert_eq!(e.turn_queue("rachel")[1]["text"], "other");
}

#[test]
fn a_switched_chat_never_displays_the_previous_edit_error() {
    let mut e = editing();
    let tag = e.queue.action_sessions.keys().next().unwrap().clone();
    e.load_turn_queue("mike");
    e.queue_failure(&tag, "edit refused", 409);
    assert_eq!(e.turn_queue_session(), "mike");
    assert!(e.turn_queue_error().is_empty());
    assert!(e.queue.edits.is_empty());
}

#[test]
fn queue_read_notifies_the_roster_only_when_count_or_pause_changes() {
    let mut e = with_queue();
    let snapshot = json!({"agents":[{"session":"rachel","queued_turn_count":2}]});
    e.mutate_roster(|r| r.apply_snapshot(snapshot.as_object().unwrap()));
    assert_eq!(e.queue_count("rachel"), 2);
    e.changes.clear();

    // No queue-updated event precedes this reply. A later refresh may
    // return the same depth with different text, or only change pause.
    for (count, paused, changed) in [
        (1, false, true),
        (1, false, false),
        (1, true, true),
        (0, true, true),
        (0, true, false),
    ] {
        e.queue.generation += 1;
        let tag = format!("turn-queue:{}:rachel", e.queue.generation);
        let items = vec![json!({"queue_id":"q2","text":tag}); count];
        let answer = json!({"items":items, "paused":paused});
        assert!(e.queue_json(&tag, answer.as_object().unwrap()));
        assert_eq!(e.queue_count("rachel"), count as i32);
        assert_eq!(e.queue_paused("rachel"), paused);
        assert!(e.changes.contains(&Change::Queue("rachel".into())));
        assert_eq!(e.changes.contains(&Change::Roster), changed);
        e.changes.clear();
    }
}
