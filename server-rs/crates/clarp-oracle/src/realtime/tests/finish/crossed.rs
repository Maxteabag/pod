//! Done sent first, then Hold, with the automatic receipt still in flight.
use super::*;

fn held_before_automatic_commit(direct: bool) -> Session {
    let mut s = ready(direct);
    s.send(&packet());
    s.receive(&speaking(), 100);
    assert_eq!(s.send(&end()), [manual()]);
    for _ in 0..2 {
        assert_eq!(
            s.send(&json!({"type":"oracle_v2.suspend_input"})),
            [Effect::Send(json!({"type":"input_audio_buffer.clear"}))]
        );
    }
    s
}

#[test]
fn a_commit_during_hold_only_confirms_the_discarded_done() {
    let error = json!({"type":"error","error":{
        "code":"input_audio_buffer_commit_empty","event_id":"oracle-done-1"}});
    for direct in [false, true] {
        for receipts in 0_usize..=2 {
            let mut s = held_before_automatic_commit(direct);
            for i in 0..receipts {
                s.receive(&cleared(&format!("clear-{i}")), 101);
            }
            s.send(&packet());
            assert!(s.send(&end()).is_empty());
            let pending = s.provider_waits().collect::<Vec<_>>();
            assert_eq!(pending.len(), 2 - receipts);
            for stale in [
                commit("vad-id"),
                heard("vad-id", "Do not."),
                error.clone(),
                speaking(),
                commit("vad-id"),
            ] {
                assert!(s.receive(&stale, 102).is_empty());
                assert_eq!(s.input_item(), None);
                assert_eq!(s.provider_waits().collect::<Vec<_>>(), pending);
            }
            for i in receipts..2 {
                s.receive(&cleared(&format!("clear-{i}")), 103);
            }
            assert_eq!(
                s.receive(&speech("fresh"), 104),
                [Effect::Send(json!({
                    "type":"input_audio_buffer.commit","event_id":"oracle-done-2"
                }))]
            );
            assert!(s.receive(&commit("vad-id"), 105).is_empty());
            assert_eq!(s.input_item(), None);
            let request = s.receive(&commit("fresh"), 106);
            let words = s.receive(&heard("fresh", "Keep it."), 107);
            if direct {
                assert!(request.is_empty());
                assert!(matches!(&words[..], [_, Effect::Event(v)]
                    if v["delegation"]["id"] == "realtime-fresh"));
            } else {
                assert_eq!(request, [user_reply("fresh")]);
            }
        }
    }
}

#[test]
fn a_late_automatic_receipt_cannot_settle_a_new_done_after_rollback() {
    let mut s = held_before_automatic_commit(true);
    s.receive(&cleared("first"), 101);
    s.receive(&cleared("second"), 102);
    s.send(&packet());
    s.receive(&speech("fresh"), 220);
    assert_eq!(
        s.send(&end()),
        [Effect::Send(json!({
            "type":"input_audio_buffer.commit","event_id":"oracle-done-2"
        }))]
    );
    let original = s.provider_waits().collect::<Vec<_>>();
    assert_eq!(original.len(), 1);
    assert!(s.receive(&commit("vad-id"), 225).is_empty());
    let old = json!({"type":"error","error":{
        "code":"input_audio_buffer_commit_empty","event_id":"oracle-done-1"}});
    assert!(s.receive(&old, 230).is_empty());
    assert_eq!(s.provider_waits().collect::<Vec<_>>(), original);
    assert!(s.input_item().is_none());
    s.receive(&commit("manual-fresh"), 235);
    assert!(s.receive(&heard("vad-id", "Do not."), 240).is_empty());
    assert!(
        matches!(&s.receive(&heard("manual-fresh", "Keep it."), 245)[..],
        [_, Effect::Event(v)] if v["delegation"]["id"] == "realtime-manual-fresh")
    );
}

#[test]
fn the_retired_done_exception_needs_both_identities_and_is_consumed_once() {
    let empty = "input_audio_buffer_commit_empty";
    for (item, code, event, repeat) in [
        ("unrelated", empty, "oracle-done-1", false),
        ("vad-id", empty, "oracle-done-2", false),
        ("vad-id", "other_error", "oracle-done-1", false),
        ("vad-id", empty, "oracle-done-1", true),
    ] {
        let mut s = held_before_automatic_commit(true);
        assert!(s.receive(&commit(item), 101).is_empty());
        let error = json!({"type":"error","error":{"code":code,"event_id":event}});
        if repeat {
            assert!(s.receive(&error, 102).is_empty());
            assert!(s.receive(&commit("vad-id"), 103).is_empty());
        }
        assert!(
            matches!(&s.receive(&error, 104)[..], [_, Effect::Event(closed)]
            if closed["type"] == "session.closed" && closed["reason"] == "provider_error")
        );
    }
}
