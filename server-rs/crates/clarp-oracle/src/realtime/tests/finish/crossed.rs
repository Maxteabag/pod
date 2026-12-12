//! Done sent first, then Hold, with the automatic receipt still in flight.
use super::*;

fn empty_error(n: usize) -> Value {
    json!({"type":"error","error":{"code":"input_audio_buffer_commit_empty",
        "event_id":format!("oracle-done-{n}")}})
}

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
                empty_error(1),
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
    let mut s = listening_after_rollback(true, true);
    let original = s.provider_waits().collect::<Vec<_>>();
    assert_eq!(original.len(), 1);
    assert!(s.receive(&commit("vad-id"), 225).is_empty());
    // The automatic receipt alone cannot prove which Done owns a tail.
    assert!(s.receive(&commit("possible-old-tail"), 226).is_empty());
    assert_eq!(s.input_item(), None);
    assert!(s.receive(&empty_error(1), 230).is_empty());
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

fn listening_after_rollback(direct: bool, manual: bool) -> Session {
    let mut s = held_before_automatic_commit(direct);
    s.receive(&cleared("first"), 101);
    s.receive(&cleared("second"), 102);
    s.send(&packet());
    s.receive(&speech("fresh"), 220);
    if manual {
        assert_eq!(
            s.send(&end()),
            [Effect::Send(json!({
                "type":"input_audio_buffer.commit","event_id":"oracle-done-2"
            }))]
        );
    } else {
        let stop = json!({"type":"input_audio_buffer.speech_stopped",
            "item_id":"fresh","audio_end_ms":200});
        s.receive(&stop, 221);
    }
    s
}

#[test]
fn two_reassigned_ids_after_a_clear_cannot_supply_words_in_either_order() {
    for direct in [false, true] {
        for ids in [["assigned-a", "assigned-b"], ["assigned-b", "assigned-a"]] {
            let mut s = listening_after_rollback(direct, true);
            let wait = s.provider_waits().collect::<Vec<_>>();
            assert_eq!(wait.len(), 1);
            for item in ids {
                assert!(s.receive(&commit(item), 230).is_empty());
            }
            for item in ["assigned-a", "assigned-b", "vad-id", "fresh"] {
                assert!(s.receive(&heard(item, "Archive it."), 240).is_empty());
            }
            assert_eq!(s.input_item(), None);
            assert_eq!(s.provider_waits().collect::<Vec<_>>(), wait);
            assert!(
                matches!(&s.timed_out()[..], [Effect::Event(error), Effect::Event(end)]
                if error["type"] == "error" && end["reason"] == "provider_error")
            );
            assert!(!s.ready());
        }
    }
}

#[test]
fn a_matching_fresh_commit_wins_even_with_an_unresolved_done() {
    for direct in [false, true] {
        for manual in [false, true] {
            let mut s = listening_after_rollback(direct, manual);
            assert!(s.receive(&commit("assigned-old"), 230).is_empty());
            assert!(
                s.receive(&heard("assigned-old", "Discard."), 231)
                    .is_empty()
            );
            let request = s.receive(&commit("fresh"), 240);
            // An unannounced receipt after an automatic commit cannot
            // replace the confirmed turn either.
            assert!(s.receive(&commit("another-tail"), 241).is_empty());
            assert_eq!(s.input_item(), Some("fresh"));
            let words = s.receive(&heard("fresh", "Keep it."), 245);
            if direct {
                assert!(request.is_empty());
                assert!(matches!(&words[..], [_, Effect::Event(v)]
                    if v["delegation"]["id"] == "realtime-fresh"));
            } else {
                assert_eq!(request, [user_reply("fresh")]);
                assert_eq!(words.len(), 1);
                s.receive(&response("answer"), 250);
                let finish = done("answer", "completed", json!([call("keep")]));
                assert!(matches!(&s.receive(&finish, 260)[..], [Effect::Event(v)]
                    if v["delegation"]["id"] == "keep"));
            }
        }
    }
}

#[test]
fn crossed_receipts_cannot_overwrite_each_others_empty_buffer_exception() {
    for order in [["vad-id", "fresh"], ["fresh", "vad-id"]] {
        let mut s = listening_after_rollback(true, true);
        for item in order {
            assert!(s.receive(&commit(item), 230).is_empty());
        }
        for n in [2, 1] {
            assert!(s.receive(&empty_error(n), 240).is_empty());
            assert_eq!(s.input_item(), Some("fresh"));
        }
        assert!(
            matches!(&s.receive(&empty_error(1), 250)[..], [_, Effect::Event(closed)]
            if closed["reason"] == "provider_error")
        );
    }
}

#[test]
fn a_newer_done_cannot_erase_an_unresolved_older_one() {
    for confirmed in [false, true] {
        let mut s = listening_after_rollback(true, true);
        if confirmed {
            s.receive(&commit("fresh"), 225);
        }
        s.send(&json!({"type":"oracle_v2.suspend_input"}));
        s.receive(&cleared("third"), 230);
        if !confirmed {
            assert!(s.receive(&commit("fresh"), 231).is_empty());
            assert!(s.receive(&empty_error(2), 232).is_empty());
        }
        s.send(&packet());
        s.receive(&speech("third"), 340);
        assert_eq!(s.send(&end()).len(), 1);
        assert!(s.receive(&commit("ambiguous"), 350).is_empty());
        assert_eq!(s.input_item(), None);
        assert!(s.receive(&commit("vad-id"), 360).is_empty());
        assert!(s.receive(&empty_error(1), 361).is_empty());
        // A rejected candidate stays retired after the crossing resolves.
        assert!(s.receive(&commit("ambiguous"), 362).is_empty());
        assert_eq!(s.input_item(), None);
        s.receive(&commit("assigned-third"), 370);
        assert_eq!(s.input_item(), Some("assigned-third"));
        assert!(
            matches!(&s.receive(&heard("assigned-third", "Keep it."), 380)[..],
            [_, Effect::Event(v)] if v["delegation"]["id"] == "realtime-assigned-third")
        );
    }
}

#[test]
fn an_onset_before_hold_cannot_hide_the_outstanding_done() {
    let mut s = ready(true);
    s.send(&packet());
    s.receive(&speaking(), 100);
    assert_eq!(s.send(&end()), [manual()]);
    s.send(&packet());
    s.receive(&speech("overlap"), 200);
    s.send(&json!({"type":"oracle_v2.suspend_input"}));
    s.receive(&cleared("clear"), 202);
    s.send(&packet());
    s.receive(&speech("fresh"), 310);
    assert_eq!(s.send(&end()).len(), 1);
    assert!(s.receive(&commit("old-reassigned"), 320).is_empty());
    assert_eq!(s.input_item(), None);
    assert!(
        s.receive(&heard("old-reassigned", "Discard."), 340)
            .is_empty()
    );
    s.receive(&commit("fresh"), 350);
    assert_eq!(s.input_item(), Some("fresh"));
}
