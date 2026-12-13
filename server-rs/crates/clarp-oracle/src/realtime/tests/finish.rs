mod crossed;

use super::*;

fn packet() -> Value {
    json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)})
}
fn end() -> Value {
    json!({"type":"oracle_v2.input_ended"})
}
fn speaking() -> Value {
    json!({"type":"input_audio_buffer.speech_started","item_id":"vad-id"})
}
fn manual() -> Effect {
    Effect::Send(json!({"type":"input_audio_buffer.commit","event_id":"oracle-done-1"}))
}

#[test]
fn done_before_or_after_vad_commits_only_spoken_input_once() {
    for early in [true, false] {
        let mut s = ready(false);
        assert!(s.send(&end()).is_empty());
        s.send(&packet());
        if early {
            assert!(s.send(&end()).is_empty());
            assert_eq!(s.receive(&speaking(), 2), [manual()]);
        } else {
            assert!(s.receive(&speaking(), 2).is_empty());
            assert_eq!(s.send(&end()), [manual()]);
        }
        assert!(s.send(&end()).is_empty());
        let result = s.receive(&commit("assigned-id"), 3);
        assert!(matches!(&result[..],[Effect::Send(v)] if v["type"]=="response.create"));
        assert!(s.receive(&commit("vad-id"), 4).is_empty());
        assert!(s.receive(&commit("assigned-id"), 5).is_empty());
    }
}

#[test]
fn silence_short_input_reopening_and_an_automatic_stop_do_not_force_a_turn() {
    let mut s = ready(false);
    s.send(&packet());
    assert!(s.send(&end()).is_empty());
    s.send(&packet());
    assert!(s.receive(&speaking(), 2).is_empty());
    s.receive(
        &json!({"type":"input_audio_buffer.speech_stopped","item_id":"vad-id"}),
        3,
    );
    assert!(s.send(&end()).is_empty());
    s.receive(&commit("vad-id"), 4);
    assert!(s.send(&end()).is_empty());
    let mut s = ready(false);
    s.send(&json!({"type":"session.input_audio.append","audio":"AQI="}));
    s.receive(&speaking(), 2);
    assert!(s.send(&end()).is_empty());
}

#[test]
fn redundant_done_errors_must_match_the_already_confirmed_commit() {
    let mut s = ready(false);
    s.send(&packet());
    s.receive(&speaking(), 2);
    assert_eq!(s.send(&end()), [manual()]);
    s.receive(&commit("vad-id"), 3);
    let error = json!({"type":"error","error":{
        "code":"input_audio_buffer_commit_empty","event_id":"oracle-done-1"}});
    assert!(s.receive(&error, 4).is_empty());
    assert!(s.ready());
    assert!(!s.receive(&error, 5).is_empty());
    assert!(!s.ready());
}

#[test]
fn done_for_the_next_speaker_buffer_survives_a_previous_ack_and_stop() {
    let mut s = ready(false);
    s.send(&packet());
    s.receive(&speaking(), 1);
    assert_eq!(s.send(&end()), [manual()]);
    s.send(&packet());
    assert!(s.send(&end()).is_empty());
    s.receive(
        &json!({"type":"input_audio_buffer.speech_stopped","item_id":"vad-id"}),
        2,
    );
    s.receive(&commit("vad-id"), 3);
    let opened = s.receive(&speech("b"), 4);
    let commits: Vec<_> = opened
        .iter()
        .filter_map(|e| match e {
            Effect::Send(m) if m["type"] == "input_audio_buffer.commit" => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["event_id"], "oracle-done-2");
    assert!(s.send(&end()).is_empty());
}

#[test]
fn a_second_commit_without_a_speech_start_cannot_supersede_a_manual_turn() {
    let mut s = ready(false);
    s.send(&packet());
    s.receive(&speaking(), 1);
    assert_eq!(s.send(&end()), [manual()]);
    s.receive(
        &json!({"type":"input_audio_buffer.speech_stopped","item_id":"vad-id"}),
        2,
    );
    let created = s.receive(&commit("vad-id"), 3);
    assert!(matches!(&created[..],[Effect::Send(v)] if v["type"]=="response.create"));
    assert!(s.receive(&commit("tail"), 4).is_empty());
    assert!(s.receive(&heard("tail", "advance"), 5).is_empty());
    assert_eq!(s.input_item(), Some("vad-id"));
    assert!(s.receive(&response("valid"), 6).is_empty());
    assert!(
        matches!(&s.receive(&heard("vad-id","stop"),7)[..], [Effect::Event(v)] if v["delta"]=="stop")
    );
    assert!(
        s.receive(&done("valid", "completed", json!([])), 8)
            .is_empty()
    );
}

#[test]
fn an_overlap_in_direct_mode_asks_for_a_whole_request() {
    let mut s = ready(true);
    s.receive(&commit("a"), 2);
    s.receive(&speech("b"), 3);
    assert!(s.receive(&heard("a", "do not"), 4).is_empty());
    s.receive(&commit("b"), 5);
    let heard_b = s.receive(&heard("b", "send it"), 6);
    assert!(matches!(&heard_b[..], [Effect::Event(t), next]
        if t["delta"]=="send it" && next == &clarify("b")));
    assert!(s.receive(&heard("b", "send it"), 7).is_empty());
    assert!(s.receive(&response("question"), 8).is_empty());
    s.receive(&audio("question"), 9);
    assert_eq!(
        s.receive(&done("question", "completed", json!([])), 10),
        [audio_complete()]
    );
    s.receive(&speech("c"), 10);
    s.receive(&commit("c"), 11);
    let clarified = s.receive(&heard("c", "please wait"), 12);
    assert!(matches!(&clarified[..], [_, Effect::Event(e)] if e["delegation"]["id"]=="realtime-c"));
}

#[test]
fn commentary_seen_by_the_users_request_never_arms_an_extra_generation() {
    let mut s = ready(false);
    s.receive(&speech("user"), 1);
    let prior = s.send(&json!({"type":"session.commentary.append","content":"report"}));
    assert!(matches!(&prior[..],[Effect::Send(m)] if m["type"]=="conversation.item.create"));
    s.receive(&commit("user"), 2);
    s.receive(&response("answer"), 3);
    assert!(
        s.receive(&done("answer", "completed", json!([])), 4)
            .is_empty()
    );
}

#[test]
fn a_closed_session_is_not_stuck_in_its_handshake() {
    let mut s = start(false, None);
    assert!(s.handshaking());
    s.receive(&created(), 0);
    assert!(s.handshaking());
    s.receive(&updated(), 1);
    assert!(!s.handshaking());
    s.send(&json!({"type":"session.close"}));
    assert!(!s.ready() && !s.handshaking());
}

#[test]
fn a_partial_update_does_not_confirm_the_session() {
    for path in [
        "/session/audio/input",
        "/session/audio/input/transcription",
        "/session/audio/input/turn_detection",
        "/session/audio/input/format",
        "/session/audio/output/format",
        "/session/tools",
    ] {
        let mut s = start(false, None);
        s.receive(&created(), 0);
        let mut ack = updated();
        let Some((parent, key)) = path.rsplit_once('/') else {
            panic!("invalid fixture path {path}")
        };
        let Some(fields) = ack.pointer_mut(parent).and_then(Value::as_object_mut) else {
            panic!("missing fixture object {parent}")
        };
        assert!(fields.remove(key).is_some(), "missing fixture key {path}");
        assert!(
            matches!(&s.receive(&ack,1)[..],[_,Effect::Event(m)] if m["reason"]=="invalid_session")
        );
        assert!(!s.ready());
        assert!(s.send(&packet()).is_empty());
    }
}

#[test]
fn a_handoff_retires_the_listening_buffer_until_new_pcm_and_a_fresh_onset() {
    let mut s = ready(true);
    s.send(&packet());
    s.receive(&speaking(), 1);
    s.hook(Hook::LocalInterrupt);
    let clear = s.send(&json!({"type":"oracle_v2.suspend_input"}));
    assert_eq!(
        clear,
        [Effect::Send(json!({"type":"input_audio_buffer.clear"}))]
    );
    assert!(s.receive(&speech("retired"), 2).is_empty());
    assert!(s.receive(&commit("retired"), 3).is_empty());
    assert!(s.receive(&heard("retired", "do not deliver"), 4).is_empty());
    assert!(s.input_item().is_none());
    assert!(s.receive(&cleared("receipt"), 4).is_empty());
    s.send(&packet());
    s.receive(&speech("new"), 5);
    s.receive(&commit("new"), 6);
    let open = s.receive(&heard("new", "deliver this"), 7);
    assert!(matches!(&open[..],[_,Effect::Event(d)] if d["delegation"]["id"]=="realtime-new"));
}

fn cleared(id: &str) -> Value {
    json!({"type":"input_audio_buffer.cleared","event_id":id})
}

fn hold(s: &mut Session) {
    s.hook(Hook::LocalInterrupt);
    assert_eq!(
        s.send(&json!({"type":"oracle_v2.suspend_input"})),
        [Effect::Send(json!({"type":"input_audio_buffer.clear"}))]
    );
    assert!(s.awaiting_provider());
}

#[test]
fn rollback_preserves_only_pcm_and_done_after_the_last_clear() {
    for twice in [false, true] {
        let mut s = ready(true);
        s.send(&packet());
        hold(&mut s);
        if twice {
            s.send(&packet());
            hold(&mut s);
            assert!(s.receive(&cleared("first"), 2).is_empty());
        }
        s.send(&packet());
        assert!(s.send(&end()).is_empty());
        if twice {
            assert!(s.receive(&cleared("first"), 3).is_empty());
        }
        assert!(s.awaiting_provider());
        assert!(s.receive(&speech("a"), 4).is_empty());
        assert!(s.receive(&commit("a"), 5).is_empty());
        assert!(s.input_item().is_none());
        assert!(s.receive(&cleared("last"), 6).is_empty());
        assert!(!s.awaiting_provider());
        for stale in [
            heard("a", "send it"),
            speech("a"),
            commit("a"),
            commit("tail"),
        ] {
            assert!(s.receive(&stale, 7).is_empty());
            assert!(s.input_item().is_none());
        }
        assert_eq!(s.receive(&speech("b"), 8), [manual()]);
        assert!(s.awaiting_provider());
        assert!(s.receive(&commit("b"), 9).is_empty());
        assert!(s.awaiting_provider());
        let fresh = heard("b", "keep it");
        assert!(matches!(&s.receive(&fresh, 10)[..], [_, Effect::Event(v)]
            if v["delegation"]["id"] == "realtime-b"));
        assert!(s.receive(&fresh, 11).is_empty());
        assert!(!s.awaiting_provider());
    }
}

#[test]
fn silence_and_invalid_clear_receipts_never_reopen_input() {
    for ack in [Value::Null, json!(" "), json!(1), json!({})] {
        let mut s = ready(false);
        hold(&mut s);
        s.send(&packet());
        assert!(s.receive(&speech("old"), 1).is_empty());
        assert!(s.receive(&commit("old"), 2).is_empty());
        assert!(s.awaiting_provider());
        let bad = json!({"type":"input_audio_buffer.cleared","event_id":ack});
        assert!(matches!(&s.receive(&bad, 3)[..], [_, Effect::Event(e)]
            if e["type"] == "session.closed"));
        assert!(!s.awaiting_provider());
        assert!(s.receive(&speech("b"), 4).is_empty());
        assert!(s.receive(&commit("b"), 5).is_empty());
        assert!(s.input_item().is_none());
    }
    let mut s = ready(true);
    hold(&mut s);
    s.send(&packet());
    hold(&mut s);
    s.receive(&cleared("first"), 1);
    s.receive(&cleared("second"), 2);
    assert!(s.receive(&speech("old"), 3).is_empty());
    s.send(&packet());
    assert!(s.receive(&speech("old"), 4).is_empty());
    assert!(s.receive(&commit("old"), 5).is_empty());
    assert!(s.input_item().is_none());
}

#[test]
fn automatic_commit_keeps_the_next_done_on_either_side_of_the_ack() {
    for early in [true, false] {
        let mut s = ready(true);
        let stop = json!({"type":"input_audio_buffer.speech_stopped","item_id":"a"});
        s.send(&packet());
        s.receive(&speech("a"), 1);
        assert!(!s.awaiting_provider());
        s.receive(&stop, 2);
        assert!(s.awaiting_provider());
        s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1920)}));
        if early {
            assert!(s.send(&end()).is_empty());
        }
        assert!(s.receive(&stop, 3).is_empty());
        assert!(s.receive(&commit("a"), 4).is_empty());
        if !early {
            assert!(s.send(&end()).is_empty());
        }
        assert_eq!(s.receive(&speech("b"), 5), [manual()]);
        assert!(s.send(&end()).is_empty());
        assert!(s.receive(&commit("a"), 6).is_empty());
        assert!(s.awaiting_provider());
        assert!(s.receive(&commit("b"), 7).is_empty());
        assert_eq!(s.input_item(), Some("b"));
    }
}

#[test]
fn a_stop_cannot_lend_its_bytes_to_a_short_or_absent_next_buffer() {
    for short in [true, false] {
        let mut s = ready(true);
        s.send(&packet());
        s.receive(&speech("a"), 1);
        s.receive(
            &json!({"type":"input_audio_buffer.speech_stopped","item_id":"a","audio_end_ms":100}),
            2,
        );
        if short {
            s.send(&json!({"type":"session.input_audio.append","audio":"AQI="}));
        }
        assert!(s.send(&end()).is_empty());
        s.receive(&commit("a"), 3);
        assert!(s.send(&end()).is_empty());
        assert!(s.receive(&speech("b"), 4).is_empty());
        assert!(s.send(&end()).is_empty());
    }
}

#[test]
fn an_old_receipt_cannot_acknowledge_a_later_hold_and_missing_ids_fail_closed() {
    let mut s = ready(true);
    hold(&mut s);
    assert!(s.receive(&cleared("previous"), 2).is_empty());
    hold(&mut s);
    s.send(&packet());
    assert!(s.receive(&cleared("previous"), 3).is_empty());
    assert!(s.awaiting_provider());
    assert!(s.receive(&speech("a"), 4).is_empty());
    assert!(s.receive(&commit("a"), 5).is_empty());
    assert!(s.receive(&heard("a", "send it"), 6).is_empty());
    assert!(s.awaiting_provider());
    let effects = s.receive(&json!({"type":"input_audio_buffer.cleared"}), 7);
    assert!(matches!(&effects[..], [_, Effect::Event(v)] if v["type"] == "session.closed"));

    for kind in [
        "input_audio_buffer.speech_stopped",
        "input_audio_buffer.committed",
    ] {
        let mut s = ready(true);
        s.send(&packet());
        s.receive(&speaking(), 2);
        let effects = s.receive(&json!({"type":kind}), 3);
        assert!(matches!(&effects[..], [_, Effect::Event(v)] if v["type"] == "session.closed"));
        assert!(s.send(&end()).is_empty());
    }
}

#[test]
fn an_early_next_onset_keeps_its_done_but_cannot_authorize_a_fragment() {
    let mut s = ready(false);
    s.send(&packet());
    s.receive(&speech("a"), 1);
    s.receive(
        &json!({"type":"input_audio_buffer.speech_stopped","item_id":"a"}),
        2,
    );
    s.send(&packet());
    assert!(s.send(&end()).is_empty());
    assert_eq!(s.receive(&speech("b"), 3), [manual()]);
    assert!(s.receive(&commit("a"), 4).is_empty());
    assert!(s.receive(&heard("a", "do not"), 5).is_empty());
    assert_eq!(s.receive(&commit("b"), 6), [clarify("b")]);
    assert!(s.send(&end()).is_empty());
}

#[test]
fn a_rejected_commit_is_never_a_fresh_manual_id() {
    for direct in [false, true] {
        for accepted in ["vad-id", "manual-id"] {
            let mut s = ready(direct);
            s.send(&packet());
            s.receive(&speaking(), 2);
            assert!(s.receive(&commit("unexpected"), 3).is_empty());
            assert_eq!(s.send(&end()), [manual()]);
            assert!(s.receive(&commit("unexpected"), 4).is_empty());
            assert!(s.receive(&heard("unexpected", "Archive it."), 5).is_empty());
            assert!(s.input_item().is_none());
            let request = s.receive(&commit(accepted), 6);
            assert_eq!(s.input_item(), Some(accepted));
            let words = s.receive(&heard(accepted, "Keep it."), 7);
            if direct {
                assert!(
                    matches!(&words[..], [_, Effect::Event(d)] if d["delegation"]["request"]=="Keep it.")
                );
            } else {
                assert_eq!(request, [user_reply(accepted)]);
            }
        }
    }
}

#[test]
fn a_failed_manual_transcript_asks_once_without_publishing_provider_details_or_tools() {
    for failure in [
        heard("manual", " "),
        json!({"type":"conversation.item.input_audio_transcription.failed",
            "item_id":"manual","error":{"message":"private"}}),
    ] {
        let mut s = ready(true);
        s.send(&packet());
        s.receive(&speaking(), 2);
        assert_eq!(s.send(&end()), [manual()]);
        s.receive(&commit("manual"), 3);
        let prompt = s.receive(&failure, 4);
        assert_eq!(
            prompt,
            [Effect::Send(json!({"type":"response.create","response":{
                "tool_choice":"none","instructions":NO_WORDS,"metadata":{"oracle_item_id":"manual"}
            }}))]
        );
        assert!(s.receive(&failure, 5).is_empty());
        assert!(s.receive(&heard("manual", "Too late."), 6).is_empty());
        s.receive(&response("repeat"), 7);
        s.receive(&audio("repeat"), 8);
        assert_eq!(
            s.receive(&done("repeat", "completed", json!([call("bad")])), 9),
            [
                audio_complete(),
                tool_output("bad", "Clarp refused this function call.")
            ]
        );
        assert!(s.receive(&heard("manual", "Too late."), 9).is_empty());
    }
}

fn pcm_ms(ms: usize) -> Value {
    json!({"type":"session.input_audio.append","audio":"6APo".repeat(16 * ms)})
}

#[test]
fn delayed_stop_retires_only_its_own_samples_and_preserves_done() {
    for when in ["before-commit", "before-start", "after-start"] {
        for duration in [99, 100, 120] {
            let mut s = ready(true);
            s.send(&pcm_ms(120));
            s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"a","audio_start_ms":10}), 120);
            s.send(&pcm_ms(200));
            // These samples are already upstream when the old stop arrives.
            s.send(&pcm_ms(duration));
            let stop = json!({"type":"input_audio_buffer.speech_stopped","item_id":"a","audio_end_ms":320});
            s.receive(&stop, 450);
            if when == "before-commit" {
                assert!(s.send(&end()).is_empty());
            }
            assert!(s.receive(&stop, 451).is_empty());
            assert!(s.receive(&commit("a"), 452).is_empty());
            if when == "before-start" {
                assert!(s.send(&end()).is_empty());
            }
            let b = json!({"type":"input_audio_buffer.speech_started","item_id":"b","audio_start_ms":310});
            let mut effects = s.receive(&b, 453);
            assert!(s.receive(&stop, 454).is_empty());
            if when == "after-start" {
                assert!(effects.is_empty());
                effects.extend(s.send(&end()));
            }
            if duration == 99 {
                assert!(effects.is_empty());
                s.send(&pcm_ms(1));
                assert_eq!(s.send(&end()), [manual()]);
            } else {
                assert_eq!(effects, [manual()]);
            }
            assert!(s.send(&end()).is_empty());
            assert!(s.receive(&commit("manual-b"), 456).is_empty());
            assert!(s.receive(&heard("a", "Do not"), 457).is_empty());
            let result = s.receive(&heard("manual-b", "archive"), 458);
            assert_eq!(result.len(), 2);
            assert!(result.contains(&clarify("manual-b")));
        }
    }
}

#[test]
fn an_unplaceable_stop_prompts_once_and_cannot_commit_ambiguous_audio() {
    for position in [
        Value::Null,
        json!(-1),
        json!(0),
        json!(321),
        json!(u64::MAX),
        json!("120"),
    ] {
        for early in [true, false] {
            let mut s = ready(true);
            s.send(&pcm_ms(200));
            s.receive(&speech("a"), 200);
            s.send(&pcm_ms(120));
            let mut stop = json!({"type":"input_audio_buffer.speech_stopped","item_id":"a"});
            if !position.is_null() {
                stop["audio_end_ms"] = position.clone();
            }
            s.receive(&stop, 330);
            s.receive(&commit("a"), 331);
            if early {
                assert!(s.send(&end()).is_empty());
            }
            let mut result = s.receive(&speech("b"), 332);
            if !early {
                result.extend(s.send(&end()));
            }
            assert_eq!(
                result,
                [
                    Effect::Send(json!({"type":"input_audio_buffer.clear"})),
                    Effect::Send(json!({"type":"response.create","response":{
                        "tool_choice":"none","instructions":UNCLEAR_END
                    }})),
                ]
            );
            assert!(s.input_item().is_none());
            assert!(s.send(&end()).is_empty());
            assert!(s.receive(&commit("b"), 333).is_empty());
            assert!(s.receive(&cleared("receipt"), 334).is_empty());
            assert!(s.receive(&heard("b", "archive it"), 335).is_empty());
            assert!(s.receive(&response("prompt"), 336).is_empty());
            s.receive(&audio("prompt"), 337);
            assert_eq!(
                s.receive(&done("prompt", "completed", json!([call("bad")])), 338),
                [
                    audio_complete(),
                    tool_output("bad", "Clarp refused this function call.")
                ]
            );
            assert!(!s.awaiting_provider());
            s.send(&pcm_ms(100));
            s.receive(&speech("fresh"), 450);
            assert_eq!(s.send(&end()), [manual()]);
        }
    }
}

#[test]
fn an_ambiguous_end_can_retry_the_same_question_but_never_after_a_hold() {
    for (hold, status) in [
        (false, "completed"),
        (true, "completed"),
        (false, "incomplete"),
        (true, "incomplete"),
    ] {
        let mut s = ready(true);
        s.send(&pcm_ms(150));
        s.receive(&speech("a"), 150);
        s.receive(
            &json!({"type":"input_audio_buffer.speech_stopped","item_id":"a"}),
            160,
        );
        s.receive(&commit("a"), 170);
        s.receive(&speech("b"), 180);
        let first = s.send(&end());
        let [clear, prompt] = &first[..] else {
            panic!("expected clear and clarification")
        };
        assert_eq!(
            clear,
            &Effect::Send(json!({"type":"input_audio_buffer.clear"}))
        );
        s.receive(&cleared("first"), 190);
        s.receive(&response("silent"), 200);
        if hold {
            s.send(&json!({"type":"oracle_v2.suspend_input"}));
        }
        let retry = s.receive(&done("silent", status, json!([])), 220);
        if hold {
            assert!(retry.is_empty());
            s.receive(&cleared("second"), 230);
        } else {
            assert_eq!(retry.as_slice(), std::slice::from_ref(prompt));
            s.receive(&response("retry"), 240);
            s.receive(&audio("retry"), 300);
            assert_eq!(
                s.receive(&done("retry", "completed", json!([])), 800),
                [audio_complete()]
            );
        }
        assert!(!s.awaiting_provider());
        s.send(&packet());
        s.receive(&speech("new"), 950);
        s.receive(&commit("new"), 980);
        assert!(matches!(&s.receive(&heard("new", "Keep it."), 990)[..],
            [_, Effect::Event(e)] if e["delegation"]["id"] == "realtime-new"));
    }
}

#[test]
fn a_crossed_done_error_survives_repeated_clears_exactly_once() {
    let error = json!({"type":"error","error":{
        "code":"input_audio_buffer_commit_empty","event_id":"oracle-done-1"}});
    for receipts in 0..=2 {
        let mut s = ready(true);
        s.send(&packet());
        s.receive(&speaking(), 100);
        assert_eq!(s.send(&end()), [manual()]);
        s.receive(&commit("vad-id"), 101);
        for _ in 0..2 {
            s.send(&json!({"type":"oracle_v2.suspend_input"}));
        }
        for i in 0..receipts {
            s.receive(&cleared(&format!("receipt-{i}")), 102);
        }
        assert!(s.receive(&error, 103).is_empty());
        assert!(s.ready());
        assert_eq!(s.awaiting_provider(), receipts < 2);
        assert!(
            matches!(&s.receive(&error, 104)[..], [_, Effect::Event(e)] if e["type"]=="session.closed")
        );
    }

    for acknowledged in [true, false] {
        let mut s = ready(true);
        s.send(&packet());
        s.receive(&speaking(), 100);
        assert_eq!(s.send(&end()), [manual()]);
        let mut unrelated = error.clone();
        if acknowledged {
            s.receive(&commit("vad-id"), 101);
            unrelated["error"]["event_id"] = json!("oracle-done-2");
        }
        s.send(&json!({"type":"oracle_v2.suspend_input"}));
        s.receive(&cleared("receipt"), 102);
        assert!(
            matches!(&s.receive(&unrelated, 103)[..], [_, Effect::Event(e)] if e["type"]=="session.closed")
        );
    }
}

#[test]
fn pending_pcm_includes_leading_silence_but_never_crosses_a_clear() {
    let mut s = ready(true);
    s.send(&pcm_ms(200));
    s.send(&json!({"type":"oracle_v2.suspend_input"}));
    s.receive(&cleared("receipt"), 250);
    s.send(&pcm_ms(99));
    s.receive(
        &json!({"type":"input_audio_buffer.speech_started","item_id":"fresh","audio_start_ms":220}),
        350,
    );
    assert!(s.send(&end()).is_empty());
    s.send(&pcm_ms(1));
    assert_eq!(s.send(&end()), [manual()]);
}
