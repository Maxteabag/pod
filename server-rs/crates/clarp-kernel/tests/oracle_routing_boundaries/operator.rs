//! A usable prefix cannot grant permission to act on a partial answer.

use super::*;

fn asked(text: &str) -> (Conversation, Route) {
    let mut call = gemini(Strategy::Operator);
    let mut out = Output::default();
    call.owns("unread");
    words(&mut call, &mut out, 1, text);
    let mut route = start(&mut call, &mut out, "old", 5);
    assert!(matches!(
        quiet(&mut call, &mut out, &mut route, 1_001),
        Step::Ask(_)
    ));
    (call, route)
}

fn rejected(answer: &Value) {
    let (mut call, mut route) = pending(Strategy::Operator, Awaiting::Answer);
    let rows = [completed("unread")];
    let mut out = Output::default();
    let step = call.route_step(&mut route, Fed::Answer(answer), &rows, &mut out, now(1_010));
    assert_eq!(step, Step::Over, "{answer}");
    assert!(call.begun().is_empty());
    assert!(out.voice.is_empty() && call.cues().is_empty());
    assert_eq!(call.routing(), 0);
    assert!(!call.route_current("old"));
    assert!(call.results_seen().is_empty() && call.active_relay().is_none());
    let saved = call.to_keep().unwrap();
    assert_eq!(saved["results_sent"], json!([]));
    assert_eq!(saved["relay_cursors"], json!({}));
    assert_eq!(out.phone.len(), 1);
    assert_eq!(out.phone[0]["type"], "oracle_v2.notice");
    assert!(!out.phone[0].to_string().contains("private"));
    assert!(matches!(&out.hooks[..], [Hook::DelegationFinished(id)] if id == "old"));

    // A valid-looking callback after failure neither revives the request
    // nor changes which words will be sent on the user's next attempt.
    let corrected = json!({"status":"completed","output":[stop()]});
    words(&mut call, &mut out, 1_020, "Only check the status.");
    let mut next = start(&mut call, &mut out, "new", 1_030);
    assert_eq!(
        call.route_step(
            &mut route,
            Fed::Answer(&corrected),
            &rows,
            &mut out,
            now(1_040)
        ),
        Step::Over
    );
    assert!(call.begun().is_empty());
    let step = quiet(&mut call, &mut out, &mut next, 2_100);
    current(Strategy::Operator, step, 1, &["Only check the status."]);
}

#[test]
fn an_explicit_noncompletion_anywhere_prevents_stops_writes_reads_and_commentary() {
    let stop_first = json!({"output":[stop(),stop()]});
    for status in [
        json!("incomplete"),
        json!("failed"),
        json!("cancelled"),
        json!("in_progress"),
        json!("queued"),
        json!("unknown"),
        json!(""),
        json!(false),
        Value::Null,
    ] {
        for mut answer in [stop_first.clone(), actions(false), actions(true)] {
            answer["status"] = status.clone();
            rejected(&answer);
            answer["status"] = json!("completed");
            for i in 0..answer["output"].as_array().unwrap().len() {
                let mut bad_item = answer.clone();
                bad_item["output"][i]["status"] = status.clone();
                rejected(&bad_item);
            }
        }
        let mut single = stop();
        single["status"] = status;
        rejected(&json!({"output":[single]}));
    }
}

#[test]
fn a_truncated_later_action_does_not_leave_a_runnable_first_action() {
    let call = json!({"type":"function_call","name":"delegate_to_agent","call_id":"second",
        "arguments":r#"{"agent":"demo","request":"private"#});
    rejected(&json!({"status":"incomplete","output":[stop(),call]}));
    // No explicit failure, but the rest of the plan still cannot be decoded.
    for broken in [
        call,
        json!({"type":"function_call","name":"cancel_agent","arguments":"[]"}),
        json!({"type":"function_call","name":"cancel_agent","arguments":"{}"}),
        json!({"type":"function_call","arguments":"{}"}),
        json!({"type":"function_call","name":"read_result","arguments":false}),
        json!({"type":"function_call","name":"delegate_to_agent","arguments":r#"{"agent":"demo","request":"private"}"#}),
        json!({"type":"function_call","name":"cancel_agent","arguments":r#"{"agent":"demo","request":false}"#}),
        json!({"type":"function_call","name":"cancel_agent","call_id":"id","arguments":r#"{"agent":"demo","request":" "}"#}),
        json!({"name":"cancel_agent","arguments":"{}"}),
        json!({"type":"error","message":"private"}),
        json!({"type":"message","content":[{"type":"output_text","text":5}]}),
        Value::Null,
    ] {
        rejected(&json!({"output":[stop(), broken]}));
        let mut answer = actions(false);
        answer["output"].as_array_mut().unwrap().push(broken);
        rejected(&answer);
    }
    for key in ["error", "incomplete_details"] {
        let mut answer = json!({"status":"completed","output":[stop(),stop()]});
        answer[key] = json!({"reason":"private provider detail"});
        rejected(&answer);
        answer[key] = Value::Null;
        answer["output"][1][key] = json!({"reason":"private provider detail"});
        rejected(&answer);
    }
}

#[test]
fn queued_functions_cannot_retry_a_rejected_plan_or_claim_the_next_command() {
    for mut call in [
        open(Strategy::Operator, "live", &Value::Null, &[], now(0)),
        gemini(Strategy::Operator),
        {
            let mut c = open(Strategy::Operator, "eleven", &Value::Null, &[], now(0));
            c.use_elevenlabs();
            c
        },
    ] {
        let mut out = Output::default();
        words(&mut call, &mut out, 1, "Old command.");
        let mut route = start(&mut call, &mut out, "first", 5);
        assert!(matches!(
            quiet(&mut call, &mut out, &mut route, 1_010),
            Step::Ask(_)
        ));
        request(&mut call, &mut out, "queued", 1_015);
        let answer = json!({"status":"failed","output":[stop()]});
        assert_eq!(
            call.route_step(&mut route, Fed::Answer(&answer), &[], &mut out, now(1_020)),
            Step::Over
        );
        request(&mut call, &mut out, "late", 1_025);
        words(&mut call, &mut out, 1_030, "Read the notes.");
        for id in ["queued", "late"] {
            assert!(!call.route_current(id));
            assert_eq!(call.next_wanted().as_deref(), Some(id));
            let mut stale = call.route(id);
            assert_eq!(
                call.route_step(&mut stale, Fed::Begin, &[], &mut out, now(1_040)),
                Step::Over
            );
        }
        assert!(call.begun().is_empty());
        assert_eq!(call.routing(), 0);
        let mut fresh = start(&mut call, &mut out, "fresh", 1_050);
        let step = quiet(&mut call, &mut out, &mut fresh, 2_100);
        current(Strategy::Operator, step, 1, &["Read the notes."]);
    }
}

#[test]
fn a_completed_stop_with_replacement_still_requires_provenance_and_keeps_its_receipt() {
    let (mut call, mut route) = asked("Stop demo and check the new report instead.");
    let mut out = Output::default();
    let answer = json!({"status":"completed","output":[{
        "type":"function_call","name":"cancel_agent","call_id":"replace","status":"completed",
        "arguments":r#"{"agent":"demo","request":"Check the new report instead."}"#
    }]});
    let Step::Write(file) =
        call.route_step(&mut route, Fed::Answer(&answer), &[], &mut out, now(1_030))
    else {
        panic!("replacement needs its provenance")
    };
    assert_eq!(file["handoff_binding"]["call_id"], "replace");
    let Step::Do {
        name,
        arguments,
        admitted,
        ..
    } = call.route_step(&mut route, Fed::Written("file"), &[], &mut out, now(1_040))
    else {
        panic!("missing confirmed replacement")
    };
    assert_eq!(name, "cancel_agent");
    assert_eq!(admitted, (1, 0));
    assert!(
        arguments["request"]
            .as_str()
            .unwrap()
            .starts_with("Check the new report instead.")
    );
    call.handoff_hold();
    let rows = [completed("unread")];
    call.supersede("demo", &rows, now(1_050));
    let receipt = json!({"status":"accepted","operation_id":"replacement"});
    assert_eq!(
        call.route_step(
            &mut route,
            Fed::Receipt(&receipt),
            &rows,
            &mut out,
            now(1_060)
        ),
        Step::Over
    );
    assert!(out.voice.is_empty() && out.phone.is_empty());
    let saved = call.to_keep().unwrap();
    assert_eq!(saved["silenced_results"], json!(["unread"]));
    assert_eq!(saved["call_work"], json!(["replacement", "unread"]));
}

#[test]
fn complete_and_statusless_plans_still_read_a_result_and_stop_the_named_agent() {
    for explicit in [false, true] {
        let (mut call, mut route) = asked("Read the last result and stop demo.");
        let mut answer = actions(false);
        if explicit {
            answer["status"] = json!("completed");
            answer["error"] = Value::Null;
            answer["incomplete_details"] = Value::Null;
            for item in answer["output"].as_array_mut().unwrap() {
                item["status"] = json!("completed");
            }
        }
        let mut out = Output::default();
        let rows = [completed("unread")];
        let step = call.route_step(
            &mut route,
            Fed::Answer(&answer),
            &rows,
            &mut out,
            now(1_010),
        );
        assert!(
            matches!(step, Step::Do { name, arguments, admitted: (1,1), .. }
            if name == "cancel_agent" && arguments["agent"] == "demo")
        );
        assert_eq!(call.begun().len(), 1);
        assert_eq!(out.voice.len(), 2);
        assert!(
            out.voice[0]["content"]
                .as_str()
                .unwrap()
                .contains("Findings for unread.")
        );
        assert_eq!(out.voice[1]["content"], "Old commentary");
        assert_eq!(call.to_keep().unwrap()["results_sent"], json!(["unread"]));
        let receipt = json!({"cancelled":true});
        assert_eq!(
            call.route_step(
                &mut route,
                Fed::Receipt(&receipt),
                &rows,
                &mut out,
                now(1_020)
            ),
            Step::Over
        );
        assert_eq!(call.routing(), 0);
    }
}

#[test]
fn an_inflight_tool_read_is_not_disclosed_or_relayed_across_a_hold() {
    for resume in [false, true] {
        let (mut call, mut route) = asked("Read demo's messages.");
        let mut out = Output::default();
        let answer = json!({"status":"completed","output":[{
            "type":"function_call","name":"read_agent_transcript","arguments":r#"{"agent":"demo"}"#
        }]});
        let step = call.route_step(&mut route, Fed::Answer(&answer), &[], &mut out, now(1_020));
        assert!(matches!(step, Step::Do { name, .. } if name == "read_agent_transcript"));
        call.handoff_hold();
        if resume {
            call.handoff_resume();
        }
        let receipt = json!({"agent":"demo","messages":[{"role":"assistant","text":"private"}]});
        let step = call.route_step(
            &mut route,
            Fed::Receipt(&receipt),
            &[],
            &mut out,
            now(1_030),
        );
        assert_eq!(step, Step::Over);
        assert!(out.voice.is_empty() && out.phone.is_empty());
        assert!(call.active_relay().is_none() && call.relays().next().is_none());
        assert_eq!(call.routing(), 0);
    }
}

#[test]
fn realtime_never_passes_a_failed_operator_prefix_to_the_voice_or_a_tool() {
    let mut call = open(Strategy::Operator, "call", &Value::Null, &[], now(0));
    call.use_openai_realtime();
    let mut out = Output::default();
    call.voice(
        &json!({"type":"oracle_v2.realtime_input","item_id":"mic"}),
        &mut out,
        now(1),
    );
    call.voice(&json!({"type":"session.input_transcript.delta","source_item":"mic","delta":"Check progress."}), &mut out, now(2));
    call.voice(&json!({"type":"session.delegation.created","source_item":"mic","delegation":{"id":"route"}}), &mut out, now(3));
    let mut route = begin_queued(&mut call, &mut out, "route", 4);
    assert!(matches!(
        quiet(&mut call, &mut out, &mut route, 1_010),
        Step::Ask(_)
    ));
    let mut answer = actions(true);
    answer["output"][3]["status"] = json!("failed");
    assert_eq!(
        call.route_step(&mut route, Fed::Answer(&answer), &[], &mut out, now(1_020)),
        Step::Over
    );
    assert!(call.begun().is_empty() && out.voice.is_empty());
    assert!(
        matches!(&out.hooks[..], [Hook::DelegationRouting(_), Hook::DelegationFinished(id)] if id=="route")
    );
}
