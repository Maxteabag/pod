use super::*;

#[test]
fn a_lost_first_clause_cannot_leave_an_actionable_second_clause() {
    for late_a in [true, false] {
        for tool_first in [true, false] {
            let mut s = answering();
            assert_eq!(s.receive(&speech("b"), 7), [interrupted(), cancel("r")]);
            assert!(s.receive(&done("r", "cancelled", json!([])), 8).is_empty());
            assert_eq!(s.receive(&commit("b"), 9), [clarify("b")]);
            if late_a {
                assert!(s.receive(&heard("a", "do not"), 10).is_empty());
            }
            assert!(s.receive(&response("clarify"), 11).is_empty());
            s.receive(&audio("clarify"), 11);
            let words = heard("b", "archive the report");
            let tool = done("clarify", "completed", json!([call("archive")]));
            let (first, second) = if tool_first {
                (&tool, &words)
            } else {
                (&words, &tool)
            };
            let mut effects = s.receive(first, 12);
            effects.extend(s.receive(second, 13));
            assert_eq!(effects.len(), 3);
            assert!(effects.contains(&audio_complete()));
            assert!(effects.contains(&transcript(
                "input",
                &words,
                "archive the report",
                if tool_first { 13 } else { 12 }
            )));
            assert!(effects.contains(&tool_output("archive", "Clarp refused this function call.")));
            assert!(s.receive(&tool, 14).is_empty());
            assert!(s.receive(&words, 15).is_empty());
            assert!(!s.awaiting_provider());

            assert_eq!(s.receive(&speech("c"), 16), [interrupted()]);
            assert_eq!(s.receive(&commit("c"), 17), [user_reply("c")]);
            s.receive(&response("fresh"), 18);
            s.receive(&heard("c", "Find the code instead."), 19);
            let finish = done("fresh", "completed", json!([call("archive"), call("find")]));
            assert!(matches!(&s.receive(&finish, 20)[..], [Effect::Event(v)]
                if v["delegation"]["id"] == "find"));
        }
    }
}

#[test]
fn a_complete_correction_still_routes_after_the_previous_generation_is_cancelled() {
    let mut s = answering();
    s.receive(&heard("a", "Send the report."), 7);
    assert_eq!(s.receive(&speech("b"), 8), [interrupted(), cancel("r")]);
    assert!(s.receive(&commit("b"), 9).is_empty());
    assert!(
        matches!(&s.receive(&heard("b", "Save a local draft instead."), 10)[..],
        [Effect::Event(v)] if v["delta"] == "Save a local draft instead.")
    );
    assert_eq!(
        s.receive(&done("r", "cancelled", json!([])), 11),
        [user_reply("b")]
    );
    s.receive(&response("current"), 12);
    let mut draft = call("draft");
    draft["arguments"] = json!(r#"{"request":"Save a draft"}"#);
    let finish = done("current", "completed", json!([draft]));
    assert!(matches!(&s.receive(&finish, 13)[..], [Effect::Event(v)]
        if v["delegation"] == json!({"id":"draft","request":"Save a draft"})));
}

#[test]
fn automatic_readouts_wait_for_cancellation_transcription_and_the_tool_continuation() {
    let mut s = ready(false);
    assert!(s.ready_for_readouts());
    assert_eq!(s.receive(&commit("a"), 2), [user_reply("a")]);
    s.receive(&heard("a", "First."), 3);
    assert!(!s.ready_for_readouts());
    // A correction can arrive before the provider names the first answer.
    assert_eq!(s.receive(&speech("b"), 4), [interrupted()]);
    assert!(s.receive(&commit("b"), 5).is_empty());
    assert!(!s.ready_for_readouts());
    assert_eq!(s.receive(&response("first"), 6), [cancel("first")]);
    assert!(!s.ready_for_readouts());
    assert_eq!(
        s.receive(&done("first", "cancelled", json!([])), 7),
        [user_reply("b")]
    );
    assert!(!s.ready_for_readouts());
    s.receive(&response("answer"), 8);
    s.receive(&audio("answer"), 9);
    s.receive(&done("other", "completed", json!([])), 10);
    assert!(!s.ready_for_readouts());

    // The matching terminal left a function waiting for this item's words.
    let end = done("answer", "completed", json!([call("look")]));
    assert_eq!(s.receive(&end, 11), [audio_complete()]);
    assert!(!s.ready_for_readouts());
    s.receive(&heard("b", "Find the code."), 12);
    assert!(!s.ready_for_readouts());
    s.hook(Hook::DelegationRouting("look".into()));
    let result = json!({"type":"session.commentary.append","content":"Found it."});
    assert!(s.send(&result).is_empty());
    assert_eq!(
        s.hook(Hook::DelegationFinished("look".into())),
        [tool_output("look", "Found it."), host_reply()]
    );
    assert!(!s.ready_for_readouts());
    s.receive(&response("continuation"), 13);
    assert!(!s.ready_for_readouts());
    s.receive(&done("continuation", "completed", json!([])), 14);
    assert!(s.ready_for_readouts());
    let older = json!({"type":"session.commentary.append","content":"Earlier result."});
    assert_eq!(
        s.send(&older),
        [Effect::Send(context("Earlier result.")), host_reply()]
    );
}

#[test]
fn provider_waits_distinguish_blocked_controls_from_host_work_and_live_speech() {
    let mut s = ready(false);
    assert!(!s.awaiting_provider());
    s.receive(&speech("a"), 2);
    assert!(!s.awaiting_provider());
    s.receive(&commit("a"), 3);
    assert!(s.awaiting_provider());
    s.hook(Hook::LocalInterrupt);
    assert!(s.awaiting_provider());
    assert_eq!(s.receive(&response("r"), 4), [cancel("r")]);
    assert!(s.awaiting_provider());
    let inactive = json!({"type":"error","error":{
        "code":"response_cancel_not_active","event_id":"cancel-r"}});
    assert!(s.receive(&inactive, 5).is_empty());
    assert!(s.awaiting_provider());
    s.receive(&done("r", "cancelled", json!([])), 6);
    assert!(!s.awaiting_provider());

    s.receive(&commit("b"), 7);
    s.receive(&response("r2"), 8);
    s.receive(&audio("r2"), 9);
    assert!(!s.awaiting_provider());
    s.receive(&done("r2", "completed", json!([call("tool")])), 10);
    assert!(s.awaiting_provider());
    s.receive(&heard("b", "look it up"), 11);
    assert!(!s.awaiting_provider());
    s.hook(Hook::DelegationRouting("tool".into()));
    assert!(!s.awaiting_provider());
    s.hook(Hook::DelegationFinished("tool".into()));
    assert!(s.awaiting_provider());
    s.receive(&response("read"), 12);
    assert!(!s.awaiting_provider());
    s.send(&json!({"type":"session.close"}));
    assert!(!s.awaiting_provider());
}

#[test]
fn replayed_deltas_do_not_play_or_change_the_missing_transcript_suffix() {
    let mut s = answering();
    let mut frame = audio("r");
    frame["event_id"] = json!("one");
    let first = s.receive(&frame, 7);
    assert_eq!(
        first,
        [Effect::Event(json!({
            "type":"session.output_audio.delta","delta":"6AM="
        }))]
    );
    assert!(s.receive(&frame, 8).is_empty());
    frame["event_id"] = json!("two");
    assert_eq!(s.receive(&frame, 9), first);
    let part = output_words("r");
    assert_eq!(
        s.receive(&part, 10),
        [transcript("output", &part, "Hei", 10)]
    );
    assert!(s.receive(&part, 11).is_empty());
    let finish = done(
        "r",
        "completed",
        json!([{"type":"message","content":[
            {"type":"output_audio","transcript":"Hei der"}
        ]}]),
    );
    assert_eq!(
        s.receive(&finish, 12),
        [
            transcript("output", &finish, " der", 12),
            Effect::Event(json!({"type":"oracle_v2.realtime_audio_complete"})),
        ]
    );
    assert!(s.receive(&finish, 13).is_empty());
    assert!(s.receive(&frame, 14).is_empty());
    assert!(s.receive(&part, 15).is_empty());
}

#[test]
fn a_terminal_replayed_out_of_order_cannot_become_a_new_generation() {
    let mut s = ready(false);
    let stale = done("stale", "completed", json!([call("retired")]));
    assert!(s.receive(&stale, 2).is_empty());
    assert_eq!(s.receive(&commit("a"), 3), [user_reply("a")]);
    s.receive(&heard("a", "find it"), 4);
    assert!(s.receive(&response("stale"), 5).is_empty());
    assert!(s.receive(&stale, 6).is_empty());
    assert!(s.awaiting_provider());
    assert!(s.receive(&response("real"), 7).is_empty());
    let current = done("real", "completed", json!([call("retired"), call("fresh")]));
    assert!(matches!(&s.receive(&current, 8)[..], [Effect::Event(v)]
        if v["delegation"]["id"] == "fresh"));
    assert!(s.receive(&current, 9).is_empty());
}

#[test]
fn malformed_terminals_cannot_acknowledge_cancellation() {
    for status in [Value::Null, json!("in_progress"), json!("failed")] {
        let mut s = answering();
        s.hook(Hook::LocalInterrupt);
        s.receive(&commit("b"), 7);
        assert!(s.awaiting_provider());
        let bad = json!({"type":"response.done","response":{"id":"r","status":status}});
        assert!(
            matches!(&s.receive(&bad, 8)[..], [Effect::Event(e), Effect::Event(end)]
            if e["type"] == "error" && end["type"] == "session.closed")
        );
        assert!(!s.awaiting_provider());
        assert!(s.receive(&done("r", "completed", json!([])), 9).is_empty());
    }
}

#[test]
fn provider_cancellation_before_the_new_onset_does_not_retire_the_overlap_guard() {
    let mut s = answering();
    assert!(s.receive(&done("r", "cancelled", json!([])), 7).is_empty());
    assert!(s.receive(&speech("b"), 8).is_empty());
    assert_eq!(s.receive(&commit("b"), 9), [clarify("b")]);
    s.receive(&response("clarify"), 10);
    s.receive(&heard("b", "send the report"), 11);
    let tool = done("clarify", "completed", json!([call("send")]));
    assert_eq!(
        s.receive(&tool, 12),
        [
            tool_output("send", "Clarp refused this function call."),
            clarify("b")
        ]
    );
}

#[test]
fn an_unrelated_readout_cannot_pause_or_replace_a_direct_transcript_wait() {
    let mut s = ready(true);
    s.receive(&commit("a"), 2);
    let transcript = s.provider_waits().collect::<Vec<_>>();
    assert_eq!(transcript.len(), 1);
    s.send(&json!({"type":"session.commentary.append","content":"report"}));
    assert_eq!(s.provider_waits().count(), 2);
    s.receive(&response("read"), 3);
    s.receive(&audio("read"), 4);
    assert_eq!(s.provider_waits().collect::<Vec<_>>(), transcript);
    s.receive(&done("read", "completed", json!([])), 5);
    assert_eq!(s.provider_waits().collect::<Vec<_>>(), transcript);
    s.receive(&heard("a", "find it"), 6);
    assert!(!s.awaiting_provider());
}

#[test]
fn the_inactive_cancel_exception_expires_when_the_next_generation_settles() {
    let mut s = answering();
    s.hook(Hook::LocalInterrupt);
    s.receive(&done("r", "completed", json!([])), 7);
    s.receive(&commit("b"), 8);
    s.receive(&response("fresh"), 9);
    s.receive(&done("fresh", "completed", json!([])), 10);
    let late = json!({"type":"error","error":{
        "code":"response_cancel_not_active","event_id":"cancel-r"}});
    assert!(matches!(&s.receive(&late, 11)[..], [_, Effect::Event(v)]
        if v["type"] == "session.closed"));
}
