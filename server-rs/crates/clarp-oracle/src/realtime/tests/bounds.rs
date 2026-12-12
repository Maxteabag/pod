use super::*;

fn closed(s: &Session, effects: Vec<Effect>) {
    assert!(
        matches!(&effects[..], [Effect::Event(error), Effect::Event(end)]
        if error["type"] == "error" && end["reason"] == "provider_error")
    );
    assert!(!s.ready() && !s.awaiting_provider());
    assert!(s.input_item().is_none());
}

#[test]
fn excessive_ids_or_arguments_fail_before_any_partial_handoff() {
    let long = "x".repeat(limits::ID_BYTES + 1);
    let mut bad = call("bad");
    bad["arguments"] = json!("x".repeat(limits::TEXT_BYTES + 1));
    for event in [
        speech(&long),
        commit(&long),
        response(&long),
        json!({"type":"response.output_audio.delta","response_id":"r",
               "event_id":long,"delta":"6AM="}),
        done("r", "completed", json!([call("first"), call(&long)])),
        done("r", "completed", json!([call("first"), bad])),
        done(
            "r",
            "completed",
            Value::Array(vec![call("first"); limits::OUTSTANDING + 1]),
        ),
    ] {
        let mut s = answering();
        s.receive(&heard("a", "request"), 7);
        let effects = s.receive(&event, 8);
        closed(&s, effects);
        assert!(
            s.receive(&done("r", "completed", json!([call("first")])), 9)
                .is_empty()
        );
    }
}

#[test]
fn authorizing_identities_are_never_evicted_to_make_room() {
    let mut s = ready(true);
    for i in 0..limits::IDS {
        assert!(s.receive(&speech(&i.to_string()), 2).is_empty());
    }
    assert!(s.receive(&speech("0"), 3).is_empty());
    let effects = s.receive(&speech("overflow"), 4);
    closed(&s, effects);

    // Seed near the limit. A duplicate remains inert, and even a valid
    // first function must not escape an over-budget terminal batch.
    let mut s = answering();
    s.receive(&heard("a", "request"), 7);
    s.seen_calls.extend((1..limits::IDS).map(|i| i.to_string()));
    let end = done("r", "completed", json!([call("1"), call("a"), call("b")]));
    let effects = s.receive(&end, 8);
    closed(&s, effects);
    assert!(s.receive(&end, 9).is_empty());

    let mut s = ready(false);
    s.seen_responses
        .extend((0..limits::IDS).map(|i| i.to_string()));
    s.receive(&commit("a"), 2);
    assert!(s.receive(&response("0"), 3).is_empty());
    assert!(s.awaiting_provider());
    let effects = s.receive(&response("overflow"), 4);
    closed(&s, effects);
}

#[test]
fn duplicate_at_the_delta_limit_is_free_but_a_new_frame_closes() {
    let mut s = answering();
    let Response::Streaming(out) = &mut s.response else {
        panic!()
    };
    out.deltas
        .extend((0..limits::DELTAS).map(|i| i.to_string()));
    let mut frame = audio("r");
    frame["event_id"] = json!("0");
    assert!(s.receive(&frame, 7).is_empty());
    frame["event_id"] = json!("overflow");
    let effects = s.receive(&frame, 8);
    closed(&s, effects);
}

#[test]
fn transcript_limits_cover_fragments_final_recovery_and_direct_authority() {
    let mut s = answering();
    let mut part = output_words("r");
    part["delta"] = json!("x".repeat(limits::TEXT_BYTES));
    assert_eq!(s.receive(&part, 7).len(), 1);
    assert!(s.receive(&part, 8).is_empty());
    part["event_id"] = json!("next");
    part["delta"] = json!("!");
    let effects = s.receive(&part, 9);
    closed(&s, effects);

    let too_long = "x".repeat(limits::TEXT_BYTES + 1);
    let mut s = answering();
    s.receive(&audio("r"), 7);
    let end = done(
        "r",
        "completed",
        json!([{"type":"message","content":[
            {"type":"output_audio","transcript":too_long}
        ]}]),
    );
    let effects = s.receive(&end, 8);
    closed(&s, effects);

    let mut s = ready(true);
    s.receive(&commit("a"), 2);
    let effects = s.receive(&heard("a", &too_long), 3);
    closed(&s, effects);
}

#[test]
fn outstanding_limits_retain_authority_only_while_work_is_pending() {
    let mut s = ready(false);
    for i in 0..=limits::OUTSTANDING {
        let id = format!("cancelled-{i}");
        assert_eq!(s.receive(&response(&id), 2), [cancel(&id)]);
        assert!(s.receive(&done(&id, "cancelled", json!([])), 3).is_empty());
    }
    assert!(s.cancels.is_empty() && s.crossed_cancel.is_none());
    for i in 0..limits::OUTSTANDING {
        let id = format!("pending-{i}");
        assert_eq!(s.receive(&response(&id), 4), [cancel(&id)]);
    }
    let effects = s.receive(&response("overflow"), 5);
    closed(&s, effects);

    let mut s = ready(false);
    let hold = json!({"type":"oracle_v2.suspend_input"});
    for _ in 0..limits::OUTSTANDING {
        assert_eq!(s.send(&hold).len(), 1);
    }
    let effects = s.send(&hold);
    closed(&s, effects);

    let mut s = ready(true);
    for i in 0..limits::OUTSTANDING {
        let item = i.to_string();
        s.receive(&commit(&item), 2);
        let effects = s.receive(&heard(&item, "request"), 3);
        assert!(matches!(&effects[..], [_, Effect::Event(v)]
            if v["type"] == "session.delegation.created"));
        s.hook(Hook::LocalInterrupt);
    }
    s.receive(&commit("overflow"), 4);
    let effects = s.receive(&heard("overflow", "request"), 5);
    closed(&s, effects);
}

#[test]
fn pending_context_is_bounded_before_setup_and_during_host_work() {
    let mut s = start(false, None);
    let append = json!({"type":"session.thinking.append","content":"piece"});
    for _ in 0..limits::CONTEXT_PARTS {
        assert!(s.send(&append).is_empty());
    }
    let effects = s.send(&append);
    closed(&s, effects);

    let mut s = answering();
    s.receive(&heard("a", "request"), 7);
    s.receive(&done("r", "completed", json!([call("route")])), 8);
    s.hook(Hook::DelegationRouting("route".into()));
    assert!(
        s.send(&json!({"type":"session.commentary.append",
        "content":"a".repeat(limits::CONTEXT_BYTES)}))
            .is_empty()
    );
    let effects = s.send(&append);
    closed(&s, effects);
}

#[test]
fn rejected_manual_candidates_share_the_socket_item_budget() {
    let mut s = ready(true);
    s.receive(&speech("expected"), 2);
    s.seen_items
        .extend((2..limits::IDS).map(|id| id.to_string()));
    assert!(s.receive(&commit("mismatch"), 3).is_empty());
    assert!(s.receive(&commit("mismatch"), 4).is_empty());
    assert!(s.ready());
    let effects = s.receive(&commit("overflow"), 5);
    closed(&s, effects);
}
