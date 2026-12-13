use super::*;

#[test]
fn a_correction_requested_at_cancellation_receipt_gets_a_new_deadline() {
    let mut s = ready(false);
    s.receive(&commit("a"));
    s.receive(&created("answer"));
    s.receive(&heard("a", "Send it."));
    s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"b"}));
    let Some(cancelled) = s.awaiting_since() else {
        panic!("missing cancellation deadline")
    };
    s.receive(&commit("b"));
    s.receive(&heard("b", "Save a draft instead."));
    assert_eq!(s.awaiting_since(), Some(cancelled));
    let done = json!({"type":"response.done","response":{"id":"answer","status":"cancelled"}});
    let received = cancelled + Duration::from_millis(19_900);
    assert!(
        matches!(&s.receive_at(&done, received)[..], [Effect::Send(v)]
        if v["type"] == "response.create" && v["response"]["metadata"]["oracle_item_id"] == "b"
            && v["response"]["tool_choice"] == "auto")
    );
    let Some(requested) = s.awaiting_since() else {
        panic!("missing creation deadline")
    };
    assert_eq!(requested, received);
    assert!(!s.expired_at(cancelled + Duration::from_millis(20_100)));
    assert!(s.expired_at(requested + PROVIDER_WAIT));
    assert!(s.receive_at(&done, received).is_empty());
    assert_eq!(s.awaiting_since(), Some(requested));
    s.receive_at(&created("draft"), received + Duration::from_millis(200));
    assert!(!s.expired_at(requested + PROVIDER_WAIT));
}

#[test]
fn a_pre_creation_interrupt_waits_for_the_original_creation_then_for_cancellation() {
    let mut s = ready(false);
    s.receive(&commit("a"));
    let original = age(&mut s, 10_000);
    s.hook(Hook::LocalInterrupt);
    assert_eq!(s.awaiting_since(), Some(original));
    let cancellation = original + Duration::from_millis(19_900);
    s.receive_at(&created("late"), cancellation);
    assert!(!s.expired_at(original + PROVIDER_WAIT));
    s.receive_at(
        &json!({"type":"error","error":{
            "code":"response_cancel_not_active","event_id":"cancel-late"
        }}),
        cancellation + Duration::from_secs(18),
    );
    assert_eq!(s.awaiting_since(), Some(cancellation));
    assert!(s.expired_at(cancellation + PROVIDER_WAIT));
}

#[test]
fn each_clear_keeps_its_original_deadline_across_other_progress() {
    let mut s = ready(false);
    s.receive(&commit("a"));
    let hold = json!({"type":"oracle_v2.suspend_input"});
    s.send(&hold);
    assert_eq!(s.waits.len(), 2);
    let first = age(&mut s, 10_000);
    s.send(&hold);
    assert_eq!(s.waits.len(), 3);
    assert_eq!(s.deadline(), Some(first + PROVIDER_WAIT));
    let second = s.waits.values().map(|d| d.since).max();
    s.receive(&created("answer"));
    assert_eq!(s.waits.len(), 2);
    assert!(s.expired_at(first + PROVIDER_WAIT));
    let ack = json!({"type":"input_audio_buffer.cleared","event_id":"first"});
    s.receive(&ack);
    assert_eq!(s.awaiting_since(), second);
    assert_eq!(s.deadline(), second.map(|at| at + PROVIDER_WAIT));
    assert!(!s.expired_at(first + PROVIDER_WAIT));
    let aged = age(&mut s, 10_000);
    s.receive(&ack);
    s.receive(&json!({"type":"response.done","response":{"id":"answer","status":"completed"}}));
    assert_eq!(s.awaiting_since(), Some(aged));
    assert!(s.expired_at(aged + PROVIDER_WAIT));
    s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"second"}));
    assert_eq!(s.awaiting_since(), None);
}

#[test]
fn manual_commit_transcript_and_repeat_have_separate_budgets() {
    let mut s = ready(true);
    s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
    s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"a"}));
    s.send(&json!({"type":"oracle_v2.input_ended"}));
    let Some(commit_due) = s.deadline() else {
        panic!("missing manual commit deadline")
    };
    let committed = commit_due - Duration::from_millis(100);
    s.receive_at(&commit("manual"), committed);
    let words_due = committed + PROVIDER_WAIT;
    assert_eq!(s.deadline(), Some(words_due));
    s.receive_at(&commit("manual"), commit_due);
    assert_eq!(s.deadline(), Some(words_due));
    let failed = json!({"type":"conversation.item.input_audio_transcription.failed",
        "item_id":"manual","error":{"message":"private"}});
    let admitted = words_due - Duration::from_nanos(1);
    assert!(
        matches!(&s.receive_at(&failed, admitted)[..], [Effect::Send(prompt)]
        if prompt["response"]["tool_choice"] == "none"
        && prompt["response"]["metadata"]["oracle_item_id"] == "manual")
    );
    assert!(s.receive_at(&heard("manual", "late"), words_due).is_empty());
    assert_eq!(s.deadline(), Some(admitted + PROVIDER_WAIT));
}

fn press(s: &mut Session, item: &str, expected: &str) {
    s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
    s.receive(&onset(item));
    assert!(
        matches!(&s.send(&json!({"type":"oracle_v2.input_ended"}))[..],
        [Effect::Send(v)] if v["type"] == "input_audio_buffer.commit"
            && v["event_id"] == expected)
    );
}

#[test]
fn a_retired_done_and_the_listening_gate_belong_only_to_their_socket() {
    let mut held = ready(true);
    let mut other = ready(true);
    press(&mut held, "a", "oracle-done-1");
    press(&mut other, "a", "oracle-done-1");
    held.send(&json!({"type":"oracle_v2.suspend_input"}));
    held.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"clear"}));
    press(&mut held, "b", "oracle-done-2");
    let assigned = commit("assigned");
    let words = heard("assigned", "Keep it.");
    assert!(held.receive(&assigned).is_empty());
    assert!(matches!(&other.receive(&assigned)[..], [Effect::Event(e)]
        if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "assigned"));
    assert!(held.receive(&words).is_empty());
    assert!(!held.ready_for_readouts());
    assert!(other.ready_for_readouts());
    assert!(
        matches!(&other.receive(&words)[..], [_, Effect::Event(request)]
        if request["source_item"] == "assigned"
            && request["delegation"]["id"] == "realtime-assigned")
    );
}

#[test]
fn reassigned_receipts_after_rollback_cannot_move_the_commit_deadline() {
    let mut s = ready(true);
    press(&mut s, "a", "oracle-done-1");
    s.send(&json!({"type":"oracle_v2.suspend_input"}));
    s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"clear"}));
    press(&mut s, "b", "oracle-done-2");
    let Some(due) = s.deadline() else {
        panic!("missing commit deadline")
    };
    for event in [
        commit("assigned-a"),
        commit("assigned-b"),
        heard("assigned-a", "Discard."),
        heard("assigned-b", "Keep."),
    ] {
        assert!(
            s.receive_at(&event, due - Duration::from_millis(1))
                .is_empty()
        );
        assert_eq!(s.deadline(), Some(due));
    }
    let effects = s.receive_at(&commit("b"), due);
    assert_timeout(&s, &effects, false);
}

#[test]
fn words_exactly_at_the_deadline_cannot_release_a_waiting_function() {
    let mut s = ready(false);
    s.receive(&commit("a"));
    let started = Instant::now();
    s.receive_at(&created("answer"), started);
    assert_eq!(s.awaiting_since(), None);
    assert_eq!(s.deadline(), Some(started + PROVIDER_WAIT));
    s.receive(&json!({"type":"response.done","response":{
        "id":"answer","status":"completed","output":[{"type":"function_call",
        "name":"delegate_to_agent","status":"completed","call_id":"route",
        "arguments":r#"{"request":"Send it."}"#}]
    }}));
    let Some(due) = s.deadline() else {
        panic!("missing transcript deadline")
    };
    let effects = s.receive_at(&heard("a", "Send it."), due);
    assert_timeout(&s, &effects, true);
}

#[test]
fn a_question_needs_audio_the_conversation_would_forward() {
    let failed = json!({"type":"conversation.item.input_audio_transcription.failed",
        "item_id":"a","error":{"message":"private"}});
    for failure in [heard("a", ""), failed] {
        for status in ["completed", "incomplete"] {
            retry_after_silence(&failure, status);
        }
    }
}

fn retry_after_silence(failure: &Value, status: &str) {
    let mut s = ready(true);
    s.receive(&commit("a"));
    let prompt = s.receive(failure);
    let [Effect::Send(first)] = &prompt[..] else {
        panic!("expected a tool-free question")
    };
    assert!(!s.ready_for_readouts());
    s.receive(&created("question"));
    let frame = |id: &str, delta: &str| {
        json!({
            "type":"response.output_audio.delta","response_id":id,"delta":delta
        })
    };
    let terminal = |id: &str, status: &str| {
        json!({
            "type":"response.done","response":{"id":id,"status":status,"output":[]}
        })
    };
    let silence = clarp_kernel::python::b64encode(&[0; 1920]);
    for delta in [" ", "invalid base64", silence.as_str()] {
        assert!(s.receive(&frame("question", delta)).is_empty());
    }
    assert!(
        matches!(&s.receive(&terminal("question", status))[..], [Effect::Send(retry)]
        if retry == first && retry["response"]["tool_choice"] == "none")
    );
    assert!(s.deadline().is_some());
    assert!(!s.ready_for_readouts());
    s.receive(&created("retry"));
    let speech = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(960));
    assert!(s.receive(&frame("question", &speech)).is_empty());
    assert!(
        matches!(&s.receive(&frame("retry", &speech))[..], [Effect::Event(e)]
        if e["type"] == "session.output_audio.delta" && e["delta"] == speech)
    );
    assert!(
        matches!(&s.receive(&terminal("retry", "completed"))[..], [Effect::Event(e)]
        if e["type"] == "oracle_v2.realtime_audio_complete")
    );
    assert!(s.ready_for_readouts());
    s.receive(&commit("fresh"));
    assert!(
        matches!(&s.receive(&heard("fresh", "Keep it."))[..], [_, Effect::Event(e)]
        if e["type"] == "session.delegation.created" && e["source_item"] == "fresh")
    );
}

#[test]
fn cancelled_narration_keeps_the_direct_binding_but_suspension_revokes_it() {
    for suspend in [false, true] {
        let mut s = ready(true);
        assert!(
            matches!(&s.receive(&commit("pending"))[..], [Effect::Event(e)]
            if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "pending")
        );
        s.send(&json!({"type":"session.commentary.append","content":"Previous result"}));
        s.receive(&created("read"));
        s.receive(
            &json!({"type":"response.output_audio.delta","response_id":"read","delta":"6AM="}),
        );
        if suspend {
            assert!(
                matches!(&s.send(&json!({"type":"oracle_v2.suspend_input"}))[..],
                [Effect::Event(retire), Effect::Send(clear)]
                if retire["type"] == "oracle_v2.realtime_input" && retire["item_id"].is_null()
                && clear["type"] == "input_audio_buffer.clear")
            );
        }
        let done = s.receive(&json!({"type":"response.done","response":{
            "id":"read","status":"cancelled","output":[]
        }}));
        let words = s.receive(&heard("pending", "Keep it."));
        assert!(matches!(&done[..], [Effect::Event(cut)]
            if cut["type"] == "session.output_audio.interrupted"));
        if suspend {
            assert!(words.is_empty());
        } else {
            assert!(
                matches!(&words[..], [Effect::Event(text), Effect::Event(delegate)]
                if text["source_item"] == "pending" && delegate["source_item"] == "pending"
                && delegate["delegation"]["request"] == "Keep it.")
            );
        }
    }
}
