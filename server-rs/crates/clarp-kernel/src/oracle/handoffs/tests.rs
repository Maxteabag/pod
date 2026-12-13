use super::*;

fn call(voice: &str) -> Call {
    Call {
        principal: "phone".into(),
        voice_session_id: voice.into(),
        provider_session: voice.into(),
        thread_id: "thread".into(),
        capable: true,
        handoff_id: String::new(),
        held: false,
    }
}

fn id(generation: i64) -> String {
    format!("hof_{generation:032x}")
}

fn offer(desk: &mut Desk, generation: i64) {
    offer_at(desk, generation, generation);
}

fn offer_at(desk: &mut Desk, generation: i64, now: i64) {
    let agent = |_: &str| {
        Ok(Agent {
            session: "agent".into(),
            agent_id: "a".into(),
            persona: "Agent".into(),
        })
    };
    let (answer, effects) = desk.offer(
        ("phone", None),
        &json!("agent"),
        agent,
        &id(generation),
        now,
    );
    assert_eq!(answer, Ok(("phone".into(), id(generation))));
    assert!(controls(&effects).is_empty());
    assert_eq!(
        desk.snapshot("phone", now)["handoff"]["generation"],
        generation
    );
}

fn phase(generation: i64, phase: &str) -> Value {
    let mut body = json!({"handoff_id":id(generation), "generation":generation, "phase":phase});
    if phase == "abandon" {
        body["reason"] = json!("local_stop");
    }
    body
}

fn ack(desk: &mut Desk, generation: i64, step: &str) -> Vec<Effect> {
    let (answer, effects) = desk.ack("phone", &phase(generation, step), generation + 1);
    assert!(answer.is_ok(), "{answer:?}");
    effects
}

fn controls(effects: &[Effect]) -> Vec<Effect> {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Call(_, ToCall::Hold | ToCall::Resume)))
        .cloned()
        .collect()
}

fn preparing() -> Desk {
    let mut desk = Desk::default();
    desk.register(call("first"), 0);
    offer(&mut desk, 1);
    let held = ack(&mut desk, 1, "preparing");
    assert_eq!(
        controls(&held),
        [Effect::Call("first".into(), ToCall::Hold)]
    );
    assert!(desk.calls["phone"].held);
    desk
}

#[test]
fn failed_or_expired_successor_releases_only_the_inherited_hold_once() {
    for last in [2, 3, KEPT as i64 + 4] {
        for expires in [false, true] {
            let mut desk = preparing();
            for generation in 2..=last {
                offer(&mut desk, generation);
                assert!(desk.calls["phone"].held);
            }
            if last > KEPT as i64 + 1 {
                let (answer, effects) = desk.ack("phone", &phase(1, "rolled_back"), last);
                assert!(matches!(answer, Err(Refused { status: 404, .. })));
                assert!(effects.is_empty());
            }
            let effects = if expires {
                desk.expire("phone", &id(last), 1, last + 10_000)
            } else {
                ack(&mut desk, last, "failed")
            };
            let resume = Effect::Call("first".into(), ToCall::Resume);
            assert_eq!(effects.first(), Some(&resume));
            assert_eq!(controls(&effects), [resume]);
            assert!(matches!(
                effects.last(),
                Some(Effect::Call(_, ToCall::Failed { note: false, .. }))
            ));
            assert!(!desk.calls["phone"].held);
            let snapshot = desk.snapshot("phone", last + if expires { 10_000 } else { 1 });
            let failed = &snapshot["handoff"];
            assert_eq!(failed["state"], "failed");
            assert_eq!(
                failed["reason"],
                if expires { "no_ack" } else { "client_failed" }
            );
            assert_eq!(failed["oracle_call"], "unknown");
            assert_eq!(failed["inherited_pause"], true);
            if !expires {
                assert!(ack(&mut desk, last, "failed").is_empty());
                offer(&mut desk, last + 1);
                assert!(controls(&ack(&mut desk, last + 1, "failed")).is_empty());
            }
            assert!(desk.expire("phone", &id(last), 1, last + 10_002).is_empty());
        }
    }
}

#[test]
fn another_failed_offer_cannot_invent_restoration_or_release_the_provider_twice() {
    for last in [3, 4, KEPT as i64 + 6] {
        let mut desk = preparing();
        offer(&mut desk, 2);
        let resume = Effect::Call("first".into(), ToCall::Resume);
        assert_eq!(controls(&ack(&mut desk, 2, "failed")), [resume]);
        for next in 3..=last {
            offer(&mut desk, next);
            assert_eq!(
                desk.snapshot("phone", next)["handoff"]["oracle_call"],
                "unknown"
            );
            if next % 2 == 1 || next == last {
                assert!(controls(&ack(&mut desk, next, "failed")).is_empty());
                assert_eq!(
                    desk.snapshot("phone", next + 1)["handoff"]["inherited_pause"],
                    true
                );
            }
        }
        let (old, effects) = desk.ack("phone", &phase(2, "rolled_back"), last + 2);
        assert!(old.is_err() && effects.is_empty());
        assert_eq!(
            desk.snapshot("phone", last + 2)["handoff"]["oracle_call"],
            "unknown"
        );
        assert!(controls(&ack(&mut desk, last, "rolled_back")).is_empty());
        let current = desk.snapshot("phone", last + 3);
        assert_eq!(current["handoff"]["oracle_call"], "running");
        assert!(current["handoff"].get("inherited_pause").is_none());

        offer(&mut desk, last + 1);
        assert!(controls(&ack(&mut desk, last + 1, "failed")).is_empty());
        assert_eq!(
            desk.snapshot("phone", last + 4)["handoff"]["oracle_call"],
            "running"
        );
    }

    let mut desk = preparing();
    offer(&mut desk, 2);
    ack(&mut desk, 2, "failed");
    desk.unregister("phone", "first");
    desk.register(call("new-call"), 3);
    offer(&mut desk, 3);
    ack(&mut desk, 3, "failed");
    let snapshot = desk.snapshot("phone", 4);
    assert_eq!(snapshot["handoff"]["oracle_call"], "running");
    assert!(snapshot["handoff"].get("inherited_pause").is_none());
}

#[test]
fn a_revoked_handoff_id_cannot_release_the_successors_hold() {
    let mut desk = preparing();
    offer(&mut desk, 2);
    let (repeat, effects) = desk.ack("phone", &phase(1, "preparing"), 3);
    assert_eq!(
        repeat.map(|body| body["handoff"]["state"].clone()),
        Ok(json!("cancelled"))
    );
    assert!(effects.is_empty());
    assert!(controls(&ack(&mut desk, 2, "preparing")).is_empty());
    let before = desk.clone();
    for step in ["rolled_back", "activating", "abandon"] {
        let (answer, effects) = desk.ack("phone", &phase(1, step), 4);
        assert!(
            matches!(answer, Err(Refused { status: 409, error, .. }) if error == "stale_generation")
        );
        assert!(effects.is_empty());
    }
    let mut wrong_generation = phase(2, "rolled_back");
    wrong_generation["generation"] = json!(1);
    let (answer, effects) = desk.ack("phone", &wrong_generation, 4);
    assert!(matches!(answer, Err(Refused { status: 409, .. })));
    assert!(effects.is_empty());
    let (answer, effects) = desk.ack("other", &phase(2, "rolled_back"), 5);
    assert!(matches!(answer, Err(Refused { status: 404, .. })));
    assert!(effects.is_empty());
    assert!(desk.expire("phone", &id(1), 2, 10_002).is_empty());
    assert!(desk.expire("phone", &id(2), 1, 10_002).is_empty());
    assert_eq!(desk, before);
    assert!(desk.calls["phone"].held);
    let said = phase(2, "rolled_back");
    let (answer, rollback) = desk.ack("phone", &said, 10_002);
    assert!(answer.is_ok());
    assert_eq!(
        controls(&rollback),
        [Effect::Call("first".into(), ToCall::Resume)]
    );
    assert!(matches!(
        rollback.last(),
        Some(Effect::Call(_, ToCall::Failed { note: true, .. }))
    ));
    assert_eq!(
        desk.snapshot("phone", 10_002)["handoff"]["oracle_call"],
        "running"
    );
    assert_eq!(desk.ack("phone", &said, 10_002), (answer, Vec::new()));
}

#[test]
fn abandonment_and_a_new_socket_end_the_right_to_release_a_hold() {
    for inherited in [false, true] {
        let mut desk = preparing();
        let current = if inherited {
            offer(&mut desk, 2);
            2
        } else {
            1
        };
        assert!(controls(&ack(&mut desk, current, "abandon")).is_empty());
        offer(&mut desk, current + 1);
        assert!(controls(&ack(&mut desk, current + 1, "failed")).is_empty());
        assert!(desk.calls["phone"].held);
    }

    let mut desk = preparing();
    offer(&mut desk, 2);
    let mut gone = desk.clone();
    gone.unregister("phone", "first");
    assert!(controls(&gone.expire("phone", &id(2), 1, 10_002)).is_empty());
    assert_eq!(
        gone.snapshot("phone", 10_003)["handoff"]["oracle_call"],
        "closed"
    );
    assert!(controls(&desk.register(call("replacement"), 3)).is_empty());
    desk.unregister("phone", "first");
    assert!(desk.expire("phone", &id(2), 1, 10_002).is_empty());
    let (answer, effects) = desk.ack("phone", &phase(2, "failed"), 10_003);
    assert!(matches!(answer, Err(Refused { status: 409, .. })));
    assert!(effects.is_empty());
    assert_eq!(desk.calls["phone"], call("replacement"));
}

#[test]
fn an_active_or_broken_call_does_not_lend_its_hold_to_an_offer() {
    for phase in ["ready", "rollback_failed"] {
        let mut desk = preparing();
        ack(&mut desk, 1, "activating");
        ack(&mut desk, 1, phase);
        offer(&mut desk, 2);
        assert!(controls(&ack(&mut desk, 2, "failed")).is_empty());
        assert!(desk.calls["phone"].held);
    }
}

#[test]
fn an_old_preparation_deadline_cannot_resume_a_call_during_a_newer_return() {
    let mut desk = preparing();
    ack(&mut desk, 1, "activating");
    ack(&mut desk, 1, "ready");
    // The original socket is still open. A return for its active parent
    // can be offered beside another outward preparation.
    offer(&mut desk, 2);
    ack(&mut desk, 2, "preparing");
    let (answer, _) = desk.offer(
        ("phone", None),
        &json!("oracle"),
        |_| unreachable!(),
        &id(3),
        4,
    );
    assert!(answer.is_ok());
    let expired = desk.expire("phone", &id(2), 2, 10_003);
    assert!(
        expired
            .iter()
            .any(|e| matches!(e, Effect::Apps(event) if event["reason"] == "prepare_timeout"))
    );
    assert!(
        expired
            .iter()
            .all(|e| !matches!(e, Effect::Call(_, ToCall::Resume | ToCall::Failed { .. })))
    );
    assert!(desk.calls["phone"].held);
}

#[test]
fn a_replacement_after_prepare_timeout_still_needs_local_capture_proof() {
    for timed_out in [false, true] {
        let mut desk = preparing();
        let released = desk.expire("phone", &id(1), 2, 10_002);
        assert_eq!(
            controls(&released),
            [Effect::Call("first".into(), ToCall::Resume)]
        );
        assert_eq!(
            desk.snapshot("phone", 10_003)["handoff"]["oracle_call"],
            "unknown"
        );
        assert!(!desk.calls["phone"].held);
        offer_at(&mut desk, 2, 10_004);
        assert_eq!(
            desk.snapshot("phone", 10_005)["handoff"]["oracle_call"],
            "unknown"
        );
        let failure = if timed_out {
            desk.expire("phone", &id(2), 1, 20_004)
        } else {
            let (answer, effects) = desk.ack("phone", &phase(2, "failed"), 10_006);
            assert!(answer.is_ok());
            effects
        };
        assert!(controls(&failure).is_empty());
        let current = desk.snapshot("phone", 20_005);
        assert_eq!(current["handoff"]["inherited_pause"], true);
        assert_eq!(current["handoff"]["oracle_call"], "unknown");
        let (stale, effects) = desk.ack("phone", &phase(1, "rolled_back"), 20_006);
        assert!(stale.is_err() && effects.is_empty());
        let (proof, effects) = desk.ack("phone", &phase(2, "rolled_back"), 20_007);
        assert!(proof.is_ok());
        assert!(controls(&effects).is_empty());
        let settled = desk.snapshot("phone", 20_008);
        assert_eq!(settled["handoff"]["oracle_call"], "running");
        assert!(settled["handoff"].get("inherited_pause").is_none());
        offer_at(&mut desk, 3, 20_009);
        assert_eq!(
            desk.snapshot("phone", 20_010)["handoff"]["oracle_call"],
            "running"
        );
    }
}

#[test]
fn only_the_failed_successor_on_the_same_call_can_confirm_a_restored_capture() {
    for expired in [false, true] {
        let mut desk = preparing();
        offer(&mut desk, 2);
        if expired {
            desk.expire("phone", &id(2), 1, 10_002);
        } else {
            ack(&mut desk, 2, "failed");
        }
        let mut gone = desk.clone();
        gone.unregister("phone", "first");
        let proof = phase(2, "rolled_back");
        let (rejected, none) = gone.ack("phone", &proof, 10_003);
        assert!(matches!(rejected, Err(Refused { status: 409, .. })));
        assert!(none.is_empty());

        let (rejected, none) = desk.ack("phone", &phase(1, "rolled_back"), 10_003);
        assert!(matches!(rejected, Err(Refused { status: 409, .. })));
        assert!(none.is_empty());
        let before = desk.snapshot("phone", 10_003)["handoff"].clone();
        assert_eq!(before["inherited_pause"], true);
        let (accepted, effects) = desk.ack("phone", &proof, 10_004);
        assert!(accepted.is_ok());
        assert!(controls(&effects).is_empty());
        let after = desk.snapshot("phone", 10_004)["handoff"].clone();
        assert_eq!(after["state"], "failed");
        assert_eq!(after["reason"], before["reason"]);
        assert_eq!(after["oracle_call"], "running");
        assert_eq!(
            after["revision"].as_i64(),
            before["revision"].as_i64().map(|n| n + 1)
        );
        assert!(after.get("inherited_pause").is_none());
        let (again, effects) = desk.ack("phone", &proof, 10_005);
        assert_eq!(
            accepted.map(|v| v["handoff"]["revision"].clone()),
            again.map(|v| v["handoff"]["revision"].clone())
        );
        assert!(effects.is_empty());

        offer(&mut desk, 3);
        ack(&mut desk, 3, "failed");
        let (ordinary, none) = desk.ack("phone", &phase(3, "rolled_back"), 10_006);
        assert!(matches!(ordinary, Err(Refused { status: 409, .. })));
        assert!(none.is_empty());
    }
}
