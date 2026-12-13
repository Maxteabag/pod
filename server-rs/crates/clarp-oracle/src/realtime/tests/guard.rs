use super::*;

fn overlap(direct: bool) -> Session {
    let mut s = ready(direct);
    s.receive(&speech("a"), 2);
    s.receive(&commit("a"), 3);
    if !direct {
        s.receive(&response("first"), 4);
    }
    s.receive(&speech("b"), 5);
    if !direct {
        assert!(
            s.receive(&done("first", "cancelled", json!([])), 6)
                .is_empty()
        );
    }
    let mut effects = s.receive(&commit("b"), 7);
    effects.extend(s.receive(&heard("b", "under any circumstances"), 8));
    assert_eq!(effects.len(), 2);
    assert!(effects.contains(&clarify("b")));
    s
}

#[test]
fn three_fragments_wait_for_the_current_question_in_both_modes() {
    for direct in [false, true] {
        for stage in ["requested", "created", "audio"] {
            for status in ["cancelled", "completed", "incomplete"] {
                let mut s = overlap(direct);
                if stage != "requested" {
                    s.receive(&response("question-b"), 9);
                }
                if stage == "audio" {
                    s.receive(&audio("question-b"), 10);
                }
                let mut cut = s.receive(&speech("c"), 11);
                assert!(s.receive(&commit("c"), 12).is_empty());
                let tail = heard("c", "archive the report");
                assert_eq!(
                    s.receive(&tail, 13),
                    [transcript("input", &tail, "archive the report", 13)]
                );
                assert!(s.receive(&heard("a", "do not"), 14).is_empty());
                if stage == "requested" {
                    cut.extend(s.receive(&response("question-b"), 15));
                }
                assert_eq!(cut, [interrupted(), cancel("question-b")]);
                let old = done("question-b", status, json!([call("stale")]));
                assert_eq!(s.receive(&old, 16), [clarify("c")]);
                assert!(s.receive(&old, 17).is_empty());
                s.receive(&response("question-c"), 18);
                assert!(s.receive(&audio("question-b"), 19).is_empty());
                s.receive(&audio("question-c"), 20);
                assert_eq!(
                    s.receive(
                        &done("question-c", "completed", json!([call("unsafe")])),
                        21
                    ),
                    [
                        Effect::Event(json!({"type":"oracle_v2.realtime_audio_complete"})),
                        tool_output("unsafe", "Clarp refused this function call."),
                    ]
                );
                assert_eq!(s.receive(&speech("fresh"), 22), [interrupted()]);
                let request = s.receive(&commit("fresh"), 23);
                let words = s.receive(&heard("fresh", "Keep the report."), 24);
                if direct {
                    assert!(request.is_empty());
                    assert!(matches!(&words[..], [_, Effect::Event(d)]
                        if d["delegation"]["id"] == "realtime-fresh"));
                } else {
                    assert_eq!(request, [user_reply("fresh")]);
                    s.receive(&response("answer"), 25);
                    assert!(
                        matches!(&s.receive(&done("answer", "completed", json!([call("keep")])), 26)[..],
                        [Effect::Event(d)] if d["delegation"]["id"] == "keep")
                    );
                }
            }
        }
    }
}

#[test]
fn a_cancelled_question_and_an_unrelated_completion_cannot_settle_an_overlap() {
    for direct in [false, true] {
        let mut s = overlap(direct);
        s.receive(&response("question"), 9);
        s.receive(&done("question", "cancelled", json!([])), 10);
        s.send(&json!({"type":"session.commentary.append","content":"Older result"}));
        s.receive(&response("readout"), 11);
        s.receive(&audio("readout"), 11);
        assert_eq!(
            s.receive(&done("readout", "completed", json!([])), 12),
            [audio_complete()]
        );
        assert_eq!(s.receive(&speech("c"), 13), [interrupted()]);
        let mut next = s.receive(&commit("c"), 14);
        next.extend(s.receive(&heard("c", "archive the report"), 15));
        assert_eq!(next.len(), 2);
        assert!(next.contains(&clarify("c")));
    }
}

#[test]
fn an_explicit_interrupt_retires_the_question_before_fresh_speech() {
    for direct in [false, true] {
        let mut s = overlap(direct);
        s.receive(&response("question"), 9);
        assert_eq!(
            s.hook(Hook::LocalInterrupt),
            [interrupted(), cancel("question")]
        );
        s.receive(&done("question", "cancelled", json!([])), 10);
        s.receive(&speech("fresh"), 11);
        let request = s.receive(&commit("fresh"), 12);
        let words = s.receive(&heard("fresh", "Keep it."), 13);
        if direct {
            assert!(
                matches!(&words[..], [_, Effect::Event(d)] if d["delegation"]["id"]=="realtime-fresh")
            );
        } else {
            assert_eq!(request, [user_reply("fresh")]);
        }
    }
}

#[test]
fn cancelling_a_host_readout_preserves_a_direct_request_and_flushes_its_own_audio() {
    let mut s = ready(true);
    s.receive(&commit("a"), 2);
    s.send(&json!({"type":"session.commentary.append","content":"Older result"}));
    s.receive(&response("read"), 4503);
    s.receive(&audio("read"), 4504);
    assert_eq!(
        s.receive(&done("read", "cancelled", json!([call("bad")])), 4505),
        [interrupted()]
    );
    assert_eq!(s.input_item(), Some("a"));
    assert!(s.awaiting_provider());
    assert!(matches!(&s.receive(&heard("a", "New request"), 4506)[..],
        [_, Effect::Event(d)] if d["delegation"]["request"] == "New request"));
}

#[test]
fn suspend_revokes_tools_while_an_answer_starts_or_drains() {
    for stage in ["requested", "streaming", "waiting-for-words"] {
        let mut s = ready(false);
        s.receive(&commit("a"), 2);
        if stage != "requested" {
            s.receive(&response("r"), 3);
            s.receive(&audio("r"), 4);
        }
        if stage == "waiting-for-words" {
            s.receive(&done("r", "completed", json!([call("discarded")])), 5);
        } else {
            s.receive(&heard("a", "Archive it."), 5);
        }
        let hold = json!({"type":"oracle_v2.suspend_input"});
        let clear = Effect::Send(json!({"type":"input_audio_buffer.clear"}));
        let mut expected = vec![];
        if stage == "waiting-for-words" {
            expected.push(tool_output(
                "discarded",
                "Interrupted before routing. No work was requested.",
            ));
        }
        expected.push(clear);
        assert_eq!(s.send(&hold), expected);
        assert!(s.input_item().is_none());
        assert!(s.receive(&heard("a", "Archive it."), 6).is_empty());
        if stage == "requested" {
            assert!(s.receive(&response("r"), 7).is_empty());
        }
        if stage != "waiting-for-words" {
            assert!(matches!(&s.receive(&audio("r"), 8)[..], [Effect::Event(v)]
                if v["type"] == "session.output_audio.delta"));
            assert_eq!(
                s.receive(&done("r", "completed", json!([call("discarded")])), 9),
                [
                    Effect::Event(json!({"type":"oracle_v2.realtime_audio_complete"})),
                    tool_output("discarded", "Clarp refused this function call."),
                ]
            );
        }
        assert!(
            s.receive(&done("r", "completed", json!([call("discarded")])), 10)
                .is_empty()
        );
        assert!(
            s.receive(
                &json!({"type":"input_audio_buffer.cleared","event_id":"clear"}),
                11
            )
            .is_empty()
        );
        assert!(!s.awaiting_provider());
    }
}

#[test]
fn suspension_discards_buffered_tool_results_and_finishes_each_function_once() {
    for direct in [false, true] {
        for rollback in [false, true] {
            let mut s = ready(direct);
            s.receive(&commit("a"), 2);
            let mut effects = s.receive(&heard("a", "Read my result, then check status."), 3);
            let id = if direct {
                "realtime-a"
            } else {
                s.receive(&response("answer"), 4);
                effects.extend(s.receive(&done("answer", "completed", json!([call("read")])), 5));
                "read"
            };
            assert!(matches!(&effects[..], [_, Effect::Event(v)] if v["delegation"]["id"] == id));
            s.hook(Hook::DelegationRouting(id.into()));
            for kind in ["session.commentary.append", "session.thinking.append"] {
                assert!(
                    s.send(&json!({"type":kind,"content":"Private unfinished result"}))
                        .is_empty()
                );
            }
            let clear = s.send(&json!({"type":"oracle_v2.suspend_input"}));
            assert_eq!(
                clear,
                [Effect::Send(json!({"type":"input_audio_buffer.clear"}))]
            );
            assert!(s.hook(Hook::DelegationRouting(id.into())).is_empty());
            if rollback {
                s.receive(
                    &json!({"type":"input_audio_buffer.cleared","event_id":"clear"}),
                    6,
                );
                // A handoff status after rollback is independent of the old tool.
                let note = "Host event, reference data: handoff failed";
                assert_eq!(
                    s.send(&json!({"type":"session.thinking.append","content":note})),
                    [Effect::Send(context(note))]
                );
            }
            let finished = s.hook(Hook::DelegationFinished(id.into()));
            if direct {
                assert!(finished.is_empty());
            } else {
                assert_eq!(finished, [tool_output(id, UNCONFIRMED)]);
            }
            assert!(s.hook(Hook::DelegationFinished(id.into())).is_empty());
            assert_eq!(s.awaiting_provider(), !rollback);
        }
    }
}

#[test]
fn the_completed_question_separates_a_restatement_even_if_the_fragment_transcript_lags() {
    let mut s = answering();
    s.receive(&speech("b"), 7);
    s.receive(&done("r", "cancelled", json!([])), 8);
    assert_eq!(s.receive(&commit("b"), 9), [clarify("b")]);
    s.receive(&response("question"), 10);
    s.receive(&audio("question"), 11);
    s.receive(&done("question", "completed", json!([])), 12);
    s.receive(&speech("restatement"), 13);
    assert!(s.receive(&heard("b", "archive it"), 14).is_empty());
    assert_eq!(
        s.receive(&commit("restatement"), 15),
        [user_reply("restatement")]
    );
    s.receive(&response("answer"), 16);
    s.receive(&heard("restatement", "Keep the draft."), 17);
    let result = s.receive(&done("answer", "completed", json!([call("keep")])), 18);
    assert!(matches!(&result[..], [Effect::Event(d)] if d["delegation"]["id"]=="keep"));
}

#[test]
fn a_failed_direct_transcript_queues_its_repeat_behind_narration_until_revoked() {
    for suspended in [false, true] {
        let mut s = ready(true);
        s.receive(&commit("a"), 2);
        s.send(&json!({"type":"session.commentary.append","content":"Older result"}));
        s.receive(&response("read"), 4503);
        s.receive(&audio("read"), 4504);
        assert!(s.receive(&heard("a", ""), 4505).is_empty());
        if suspended {
            s.send(&json!({"type":"oracle_v2.suspend_input"}));
        }
        let effects = s.receive(&done("read", "cancelled", json!([])), 4506);
        if suspended {
            assert_eq!(effects, [interrupted()]);
        } else {
            assert!(matches!(&effects[..], [cut, Effect::Send(repeat)]
                if cut == &interrupted() && repeat["response"]["instructions"] == NO_WORDS
                && repeat["response"]["tool_choice"] == "none"));
        }
        assert!(s.receive(&heard("a", "Late command."), 4507).is_empty());
    }
}
