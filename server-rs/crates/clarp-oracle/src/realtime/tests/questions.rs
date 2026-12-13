use super::*;

fn failed(item: &str) -> Value {
    json!({"type":"conversation.item.input_audio_transcription.failed",
        "item_id":item, "error":{"message":"private provider detail"}})
}

fn awaiting_repeat(direct: bool, failure: &Value) -> Session {
    let mut s = ready(direct);
    s.receive(&speech("a"), 10);
    let request = s.receive(&commit("a"), 200);
    if direct {
        assert!(request.is_empty());
        assert_eq!(s.receive(failure, 250), [repeat("a")]);
    } else {
        assert_eq!(request, [user_reply("a")]);
        s.receive(&response("answer"), 220);
        assert!(s.receive(failure, 250).is_empty());
        // Even an ordinary answer without a function cannot stand in for
        // the question about the missing transcript.
        s.receive(&audio("answer"), 300);
        assert_eq!(
            s.receive(&done("answer", "completed", json!([])), 400),
            [audio_complete(), repeat("a")]
        );
    }
    assert!(s.receive(&heard("a", "Too late."), 410).is_empty());
    s
}

fn accepts_restatement(s: &mut Session, direct: bool) {
    assert_eq!(s.receive(&speech("fresh"), 2000), [interrupted()]);
    let request = s.receive(&commit("fresh"), 2400);
    let words = s.receive(&heard("fresh", "Keep the report."), 2450);
    if direct {
        assert!(request.is_empty());
        assert!(matches!(&words[..], [_, Effect::Event(v)]
            if v["delegation"]["request"] == "Keep the report."));
    } else {
        assert_eq!(request, [user_reply("fresh")]);
        assert_eq!(words.len(), 1);
        s.receive(&response("new"), 2500);
        let mut keep = call("keep");
        keep["arguments"] = json!(r#"{"request":"Keep the report."}"#);
        let effects = s.receive(&done("new", "completed", json!([keep])), 2550);
        assert!(matches!(&effects[..], [Effect::Event(v)] if v["delegation"]["id"] == "keep"));
    }
}

#[test]
fn interrupting_a_repeat_cannot_turn_the_surviving_clause_into_work() {
    for direct in [false, true] {
        for failure in [failed("a"), heard("a", " ")] {
            for stage in ["requested", "created", "speaking", "retry"] {
                let mut s = awaiting_repeat(direct, &failure);
                if stage == "retry" {
                    s.receive(&response("silent"), 420);
                    assert_eq!(
                        s.receive(&done("silent", "completed", json!([])), 430),
                        [repeat("a")]
                    );
                }
                if stage != "requested" {
                    s.receive(&response("repeat"), 500);
                }
                if stage == "speaking" {
                    s.receive(&audio("repeat"), 600);
                }
                let mut cut = s.receive(&speech("b"), 650);
                if stage == "speaking" {
                    // The phone may confirm the interruption while the new
                    // fragment is already underway. This cannot reset it.
                    assert_eq!(s.hook(Hook::LocalInterrupt), [interrupted()]);
                }
                assert!(s.receive(&commit("b"), 850).is_empty());
                let tail = heard("b", "archive the report");
                assert_eq!(
                    s.receive(&tail, 860),
                    [transcript("input", &tail, "archive the report", 860)]
                );
                if stage == "requested" {
                    cut.extend(s.receive(&response("repeat"), 900));
                }
                assert_eq!(cut, [interrupted(), cancel("repeat")]);
                assert!(s.receive(&audio("repeat"), 910).is_empty());
                let old = done("repeat", "completed", json!([call("old")]));
                assert_eq!(s.receive(&old, 920), [clarify("b")]);
                assert!(s.receive(&old, 930).is_empty());
                s.receive(&response("question"), 950);
                s.receive(&audio("question"), 1000);
                assert_eq!(
                    s.receive(&done("question", "completed", json!([])), 1800),
                    [audio_complete()]
                );
                accepts_restatement(&mut s, direct);
            }
        }
    }
}

#[test]
fn failure_before_the_first_routed_answer_is_created_already_guards_the_next_item() {
    let mut s = ready(false);
    assert_eq!(s.receive(&commit("a"), 10), [user_reply("a")]);
    assert!(s.receive(&failed("a"), 20).is_empty());
    assert_eq!(s.receive(&commit("b"), 30), [interrupted()]);
    let tail = heard("b", "send it");
    assert_eq!(
        s.receive(&tail, 40),
        [transcript("input", &tail, "send it", 40)]
    );
    assert_eq!(s.receive(&response("answer"), 50), [cancel("answer")]);
    let crossed = done("answer", "completed", json!([call("stale")]));
    assert_eq!(s.receive(&crossed, 60), [clarify("b")]);
}

#[test]
fn a_silent_question_retries_once_without_releasing_tools_or_replaying_an_old_response() {
    for direct in [false, true] {
        for (first, second, speaks) in [
            ("completed", "completed", true),
            ("completed", "completed", false),
            ("completed", "incomplete", false),
            ("incomplete", "completed", true),
            ("incomplete", "completed", false),
            ("incomplete", "incomplete", false),
        ] {
            let mut s = awaiting_repeat(direct, &failed("a"));
            let original = s.provider_waits().collect::<Vec<_>>();
            assert_eq!(original.len(), 1);
            s.receive(&response("first"), 500);
            assert!(s.receive(&audio("foreign"), 510).is_empty());
            assert_eq!(s.receive(&output_words("first"), 520).len(), 1);
            let terminal = done(
                "first",
                first,
                json!([call("forbidden"),
                {"type":"message","content":[{"type":"output_audio","transcript":"Repeat?"}]}]),
            );
            let retry = s.receive(&terminal, 530);
            if first == "incomplete" {
                assert_eq!(retry, [repeat("a")]);
            } else {
                assert_eq!(
                    retry,
                    [
                        tool_output("forbidden", "Clarp refused this function call."),
                        repeat("a")
                    ]
                );
            }
            let pending = s.provider_waits().collect::<Vec<_>>();
            assert_eq!(pending.len(), 1);
            assert_ne!(pending, original);
            for replay in [response("first"), audio("first"), terminal] {
                assert!(s.receive(&replay, 540).is_empty());
            }
            assert_eq!(s.provider_waits().collect::<Vec<_>>(), pending);
            let mut created = response("retry");
            created["response"]["metadata"] = json!({"oracle_item_id":"a"});
            assert!(s.receive(&created, 600).is_empty());
            assert!(!s.awaiting_provider());
            let finished = done("retry", second, json!([]));
            if speaks {
                s.receive(&audio("retry"), 700);
                assert_eq!(s.receive(&finished, 1800), [audio_complete()]);
                accepts_restatement(&mut s, direct);
            } else {
                assert!(matches!(&s.receive(&finished, 1800)[..],
                    [Effect::Event(e), Effect::Event(end)]
                    if e["type"] == "error" && end["reason"] == "provider_error"));
                assert!(!s.ready() && !s.awaiting_provider());
                assert!(s.receive(&commit("b"), 1850).is_empty());
            }
        }
    }
}

#[test]
fn an_incomplete_question_with_audio_is_neither_repeated_nor_settled() {
    for direct in [false, true] {
        let mut s = awaiting_repeat(direct, &failed("a"));
        s.receive(&response("partial"), 500);
        assert_eq!(s.receive(&audio("partial"), 510).len(), 1);
        let terminal = done("partial", "incomplete", json!([call("forbidden")]));
        assert!(s.receive(&terminal, 520).is_empty());
        assert_eq!(s.receive(&speech("b"), 600), [interrupted()]);
        let mut effects = s.receive(&commit("b"), 800);
        let tail = heard("b", "archive it");
        effects.extend(s.receive(&tail, 820));
        assert_eq!(effects.len(), 2);
        assert!(effects.contains(&transcript("input", &tail, "archive it", 820)));
        assert!(effects.contains(&clarify("b")));
    }
}

#[test]
fn conflicting_question_metadata_cannot_release_the_guard_even_after_audio() {
    for terminal in [false, true] {
        let mut s = awaiting_repeat(true, &failed("a"));
        let mut event = if terminal {
            s.receive(&response("question"), 500);
            s.receive(&audio("question"), 600);
            done("question", "completed", json!([]))
        } else {
            response("question")
        };
        event["response"]["metadata"] = json!({"oracle_item_id":"another-item"});
        assert!(
            matches!(&s.receive(&event, 700)[..], [Effect::Event(error), Effect::Event(end)]
            if error["type"] == "error" && end["reason"] == "invalid_session")
        );
        assert!(!s.ready());
    }
}

#[test]
fn a_silent_retry_keeps_a_later_readout_queued_without_resending_its_context() {
    let mut s = awaiting_repeat(true, &failed("a"));
    s.receive(&response("first"), 500);
    let note = json!({"type":"session.commentary.append","content":"Earlier result"});
    assert_eq!(s.send(&note), [Effect::Send(context("Earlier result"))]);
    assert_eq!(
        s.receive(&done("first", "completed", json!([])), 600),
        [repeat("a")]
    );
    s.receive(&response("retry"), 700);
    s.receive(&audio("retry"), 800);
    assert_eq!(
        s.receive(&done("retry", "completed", json!([])), 1800),
        [audio_complete(), host_reply()]
    );
}

#[test]
fn a_late_transcription_failure_cannot_duplicate_or_rearm_the_question_for_its_item() {
    for failure_at in ["requested", "streaming", "settled"] {
        let mut s = answering();
        s.receive(&speech("b"), 100);
        s.receive(&done("r", "cancelled", json!([])), 110);
        assert_eq!(s.receive(&commit("b"), 250), [clarify("b")]);
        if failure_at == "requested" {
            assert!(s.receive(&failed("b"), 260).is_empty());
        }
        s.receive(&response("question"), 300);
        if failure_at == "streaming" {
            assert!(s.receive(&failed("b"), 310).is_empty());
        }
        s.receive(&audio("question"), 400);
        assert_eq!(
            s.receive(&done("question", "completed", json!([])), 1800),
            [audio_complete()]
        );
        if failure_at == "settled" {
            assert!(s.receive(&failed("b"), 1810).is_empty());
        }
        assert!(s.receive(&heard("b", "Too late."), 1820).is_empty());
        accepts_restatement(&mut s, false);
    }
}
