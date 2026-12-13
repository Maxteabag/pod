//! Check the message the delegation book actually gives the Host to send.
use super::*;
use clarp_kernel::oracle::gemini::{Effect, Gemini};
use clarp_kernel::oracle::{delegations, tools};

fn microphone(call: &mut Conversation, out: &mut Output, ms: i64) {
    call.phone(
        r#"{"type":"session.input_audio.append","audio":"6AM="}"#,
        out,
        now(ms),
    );
}

fn reply(call: &mut Conversation, out: &mut Output, ms: i64, text: &str) {
    call.voice(
        &json!({"type":"session.output_transcript.delta","event_id":format!("reply-{ms}"),
            "delta":text,"start_ms":ms,"end_ms":ms}),
        out,
        now(ms),
    );
}

fn delivered(
    call: &mut Conversation,
    out: &mut Output,
    route: &mut Route,
    ms: i64,
    expected: &str,
) {
    let Step::Write(file) = quiet(call, out, route, ms) else {
        panic!("expected a direct handoff");
    };
    assert!(!call.has_unrouted_gemini_input());
    assert_eq!(file["handoff_binding"]["delegation_id"], route.ident());
    assert_eq!(file["handoff_binding"]["target_session"], "demo");
    let Step::Do {
        name,
        arguments,
        call_id,
        admitted,
    } = call.route_step(route, Fed::Written("voice-file"), &[], out, now(ms + 1))
    else {
        panic!("missing direct tool invocation");
    };
    assert_eq!(name, "investigate_with_oracle");
    assert_eq!(admitted, (call.revision(), 0));
    assert_eq!(call.begun().len(), 1);
    let agents = [tools::Agent {
        agent_id: "demo-id",
        session: "demo",
        persona: "Demo",
        backend: "test",
        personality: "",
        janitor: false,
        archived: false,
    }];
    let tools::Plan::Hand {
        agent,
        operation_id,
        request,
    } = tools::plan((&name, &arguments, &call_id), "phone", &agents, "demo").unwrap()
    else {
        panic!("missing delegation");
    };
    let asked = delegations::Asked {
        delegation_id: &operation_id,
        session: agent.session,
        request: &request,
        owner: "phone",
    };
    let target = delegations::Agent {
        agent_id: agent.agent_id,
        janitor: agent.janitor,
    };
    let delegations::Taken::ToAdmit(admit) = delegations::Book::default()
        .take(&asked, Some(target), false, ms + 2)
        .unwrap()
    else {
        panic!("missing agent message");
    };
    let (body, reference) = admit
        .text
        .split_once("\n\n<oracle-reference-data>")
        .unwrap();
    assert_eq!(
        body.split_once("Current user message, verbatim:\n")
            .unwrap()
            .1,
        expected
    );
    assert_eq!(file["router_summary"], body);
    assert!(reference.contains("voice-file"));
    let receipt = tools::handed("accepted", &operation_id, agent.session);
    assert_eq!(
        call.route_step(route, Fed::Receipt(&receipt), &[], out, now(ms + 3)),
        Step::Over
    );
    assert!(call.owned().contains(&operation_id));
    assert_eq!(call.routing(), 0);
}

fn personal_packets() -> impl FnMut(&mut Conversation, &mut Output, i64, Value) {
    let mut provider = Gemini::new("model".into(), "voice".into(), 0.);
    provider.send(&json!({"type":"session.start"}), 0.);
    move |call: &mut Conversation, out: &mut Output, ms: i64, message| {
        let effects = provider
            .personal_message(message, ms as f64 / 1000., true, || format!("event-{ms}"))
            .unwrap();
        for effect in effects {
            let Effect::Event(event) = effect else {
                panic!("unexpected effect")
            };
            call.voice(&event, out, now(ms));
        }
        provider.withdraw_cancelled(call, now(ms));
    }
}

fn begin_negation(
    call: &mut Conversation,
    out: &mut Output,
    packet: &mut impl FnMut(&mut Conversation, &mut Output, i64, Value),
) -> Route {
    packet(call, out, 0, json!({"setupComplete":{}}));
    microphone(call, out, 1);
    packet(
        call,
        out,
        2,
        json!({
            "serverContent":{"inputTranscription":{"text":"Do not "}},
            "toolCall":{"functionCalls":[{"id":"x","name":"delegate_to_agent",
                "args":{"request":"archive the report"}}]}
        }),
    );
    begin_queued(call, out, "x", 3)
}

#[test]
fn gemini_direct_ack_cannot_split_a_pending_negation() {
    for ack in [None, Some("Okay"), Some("Ja, jeg hører deg.")] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        let mut route = begin_negation(&mut call, &mut out, &mut packet);
        microphone(&mut call, &mut out, 950);
        if let Some(text) = ack {
            packet(
                &mut call,
                &mut out,
                1200,
                json!({"serverContent":{
                    "outputTranscription":{"text":text},"turnComplete":true
                }}),
            );
            assert_eq!(call.fragments()[1].text, text);
        }
        // The Host's microphone wait keeps x open until the stream flush.
        packet(
            &mut call,
            &mut out,
            2100,
            json!({"serverContent":{
                "inputTranscription":{"text":"archive the report"}
            }}),
        );
        assert_eq!(call.quiet_at(), 3100);
        delivered(
            &mut call,
            &mut out,
            &mut route,
            3100,
            "Do not archive the report",
        );
        words(&mut call, &mut out, 3110, "Read the notes.");
        let mut next = start(&mut call, &mut out, "next", 3120);
        delivered(&mut call, &mut out, &mut next, 4110, "Read the notes.");
    }
}

#[test]
fn a_direct_ack_keeps_multiple_fragments_but_not_an_earlier_answered_turn() {
    let mut call = gemini(Strategy::DirectContact);
    let mut out = Output::default();
    words(&mut call, &mut out, 1, "What day is it?");
    reply(&mut call, &mut out, 2, "Monday.");
    words(&mut call, &mut out, 3, "Keep the original.");
    words(&mut call, &mut out, 1200, "Do not");
    // Even a function waiting in the queue must retain its original turn.
    request(&mut call, &mut out, "x", 1210);
    microphone(&mut call, &mut out, 1800);
    reply(&mut call, &mut out, 1900, "All right.");
    words(&mut call, &mut out, 2900, "delete it.");
    reply(&mut call, &mut out, 3000, "Understood.");
    let mut route = begin_queued(&mut call, &mut out, "x", 3100);
    delivered(
        &mut call,
        &mut out,
        &mut route,
        3900,
        "Keep the original. Do not delete it.",
    );
}

#[test]
fn an_ambiguous_direct_split_asks_once_and_cannot_be_retried_by_a_queued_function() {
    for case in [
        "no audio",
        "later audio",
        "later function",
        "interrupted",
        "lost prefix",
    ] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        words(&mut call, &mut out, 1, "Do not ");
        let mut route = start(&mut call, &mut out, "x", 2);
        if case != "no audio" {
            microphone(&mut call, &mut out, 950);
        }
        reply(&mut call, &mut out, 1200, "Okay");
        match case {
            "later audio" => {
                microphone(&mut call, &mut out, 1300);
                reply(&mut call, &mut out, 1400, ".");
            }
            "interrupted" => call.voice(
                &json!({"type":"session.output_audio.interrupted"}),
                &mut out,
                now(1300),
            ),
            "lost prefix" => {
                for i in 1..=30 {
                    reply(&mut call, &mut out, 1200 + i * 1200, "More output.");
                }
            }
            _ => {}
        }
        let at = if case == "lost prefix" { 38_000 } else { 2100 };
        words(&mut call, &mut out, at, "archive the report");
        if case == "later function" {
            request(&mut call, &mut out, "y", at + 1);
        }
        assert_eq!(
            quiet(&mut call, &mut out, &mut route, at + 1000),
            Step::Over,
            "{case}"
        );
        if case == "later function" {
            assert_eq!(call.next_wanted().as_deref(), Some("y"));
            let mut queued = call.route("y");
            assert_eq!(
                call.route_step(&mut queued, Fed::Begin, &[], &mut out, now(at + 1001)),
                Step::Over
            );
        }
        assert_eq!(call.routing(), 0);
        assert!(call.begun().is_empty());
        assert_eq!(call.routed_revision(), 2);
        let questions: Vec<_> = out
            .voice
            .iter()
            .filter(|e| e["type"] == "session.commentary.append")
            .collect();
        assert_eq!(questions.len(), 1);
        assert!(
            questions[0]["content"]
                .as_str()
                .unwrap()
                .contains("repeat the full request")
        );
        words(&mut call, &mut out, at + 1010, "Read the notes.");
        let mut next = start(&mut call, &mut out, "next", at + 1020);
        delivered(&mut call, &mut out, &mut next, at + 2010, "Read the notes.");
    }
}

#[test]
fn withdrawing_a_direct_request_at_the_ack_does_not_authorize_a_stranded_suffix() {
    for case in ["fresh", "early", "late", "partial", "later audio"] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        words(&mut call, &mut out, 1, "Do not ");
        let mut route = start(&mut call, &mut out, "x", 2);
        if case == "partial" {
            words(&mut call, &mut out, 100, "ever ");
        }
        microphone(&mut call, &mut out, 950);
        reply(&mut call, &mut out, 1200, "Okay");
        if case == "early" {
            call.withdraw_gemini_request("x", now(1300));
        }
        if case == "later audio" {
            microphone(&mut call, &mut out, 1400);
        }
        if case != "fresh" {
            words(&mut call, &mut out, 2100, "archive the report");
            request(&mut call, &mut out, "y", 2101);
        }
        if case != "early" {
            call.withdraw_gemini_request("x", now(2200));
        }
        assert_eq!(quiet(&mut call, &mut out, &mut route, 3100), Step::Over);
        if case != "fresh" {
            let mut queued = begin_queued(&mut call, &mut out, "y", 3101);
            assert_eq!(quiet(&mut call, &mut out, &mut queued, 3102), Step::Over);
        }
        assert!(call.begun().is_empty());
        assert_eq!(call.routing(), 0);
        microphone(&mut call, &mut out, 3105);
        words(&mut call, &mut out, 3110, "Only check status.");
        let mut next = start(&mut call, &mut out, "next", 3120);
        delivered(&mut call, &mut out, &mut next, 4110, "Only check status.");
    }
}

fn clarify_delayed_suffix(
    call: &mut Conversation,
    out: &mut Output,
    mut packet: impl FnMut(&mut Conversation, &mut Output, i64, Value),
) {
    packet(
        call,
        out,
        2100,
        json!({
            "serverContent":{"inputTranscription":{"text":"archive the report"}},
            "toolCall":{"functionCalls":[{"id":"y","name":"delegate_to_agent",
                "args":{"request":"archive the report"}}]}
        }),
    );
    assert_eq!(call.revision(), 2);
    assert!(call.has_unrouted_gemini_input());
    let mut route = begin_queued(call, out, "y", 2101);
    assert_eq!(quiet(call, out, &mut route, 3100), Step::Over);
    assert_eq!(call.routed_revision(), 2);
    assert!(!call.has_unrouted_gemini_input());
    request(call, out, "retry", 3101);
    assert_eq!(call.next_wanted().as_deref(), Some("retry"));
    let mut retry = call.route("retry");
    assert_eq!(
        call.route_step(&mut retry, Fed::Begin, &[], out, now(3101)),
        Step::Over
    );
    assert!(call.begun().is_empty());
    assert_eq!(call.routing(), 0);
    let questions: Vec<_> = out
        .voice
        .iter()
        .filter(|e| e["type"] == "session.commentary.append")
        .collect();
    assert_eq!(questions.len(), 1);
    assert_eq!(
        questions[0]["content"],
        "The request may be incomplete. Ask the user to repeat the full request. Do not repeat work already handed off."
    );

    microphone(call, out, 3200);
    words(call, out, 3210, "Do not archive the report");
    let mut repeated = start(call, out, "repeated", 3211);
    delivered(call, out, &mut repeated, 4210, "Do not archive the report");
}

#[test]
fn gemini_playback_flush_and_withdrawal_cannot_release_a_delayed_suffix() {
    let flush = json!({"serverContent":{"interrupted":true}});
    let cancel = json!({"toolCallCancellation":{"ids":["x"]}});
    for frames in [
        vec![flush.clone(), cancel.clone()],
        vec![cancel, flush],
        vec![json!({
            "serverContent":{"interrupted":true},
            "toolCallCancellation":{"ids":["x"]}
        })],
    ] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        let mut old = begin_negation(&mut call, &mut out, &mut packet);
        microphone(&mut call, &mut out, 950);
        reply(&mut call, &mut out, 1200, "Okay");
        for (ms, frame) in (1300..).zip(frames) {
            packet(&mut call, &mut out, ms, frame);
        }
        assert!(
            out.phone
                .iter()
                .any(|e| e["type"] == "oracle_v2.playback_flush")
        );
        assert_eq!(call.routed_revision(), 1);
        assert_eq!(quiet(&mut call, &mut out, &mut old, 1400), Step::Over);
        assert_eq!(call.routing(), 0);
        assert!(!call.has_unrouted_gemini_input());
        clarify_delayed_suffix(&mut call, &mut out, packet);
    }
}

#[test]
fn gemini_cancellation_either_side_of_the_first_ack_cannot_release_a_delayed_suffix() {
    for cancelled in [970, 1300] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        let mut old = begin_negation(&mut call, &mut out, &mut packet);
        microphone(&mut call, &mut out, 950);
        let ack = json!({"serverContent":{"outputTranscription":{"text":"Okay"}}});
        if cancelled > 1200 {
            packet(&mut call, &mut out, 1200, ack.clone());
        }
        packet(
            &mut call,
            &mut out,
            cancelled,
            json!({"toolCallCancellation":{"ids":["x"]}}),
        );
        assert!(!call.route_current("x"));
        // The stale quiet wake can finish X even before the first reply.
        let wake = now(call.quiet_at().max(cancelled + 1));
        assert_eq!(
            call.route_step(&mut old, Fed::Failed, &[], &mut out, wake),
            Step::Over
        );
        if cancelled < 1200 {
            packet(&mut call, &mut out, 1200, ack);
        }
        assert_eq!(call.fragments()[1].text, "Okay");
        assert_eq!((call.routing(), call.routed_revision()), (0, 1));
        assert!(!call.has_unrouted_gemini_input());
        clarify_delayed_suffix(&mut call, &mut out, packet);
    }
}

#[test]
fn cancellation_with_a_transcript_keeps_only_an_independent_spoken_turn() {
    for (pending, resumed) in [(true, false), (true, true), (false, true)] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        let mut old = begin_negation(&mut call, &mut out, &mut packet);
        if pending {
            microphone(&mut call, &mut out, 950);
        }
        if resumed {
            microphone(&mut call, &mut out, 2200);
        }
        // The driver observes all the packet's words before withdrawing X.
        // Fresh audio cannot account for a still-unheard part of X.
        let text = if pending {
            "archive the report"
        } else {
            "Read the notes."
        };
        packet(
            &mut call,
            &mut out,
            2250,
            json!({
                "toolCallCancellation":{"ids":["x"]},
                "serverContent":{"inputTranscription":{"text":text}}
            }),
        );
        assert_eq!((call.revision(), call.routed_revision()), (2, 1));
        assert_eq!(
            call.route_step(&mut old, Fed::Failed, &[], &mut out, now(2251)),
            Step::Over
        );
        reply(&mut call, &mut out, 2300, "Okay");
        let mut next = start(&mut call, &mut out, "y", 2301);
        if pending {
            assert_eq!(quiet(&mut call, &mut out, &mut next, 3250), Step::Over);
            assert!(call.begun().is_empty() && call.owned().is_empty());
            assert_eq!(
                out.voice.last().unwrap()["type"],
                "session.commentary.append"
            );
        } else {
            delivered(&mut call, &mut out, &mut next, 3250, "Read the notes.");
        }
    }
}

#[test]
fn more_sound_cannot_relabel_a_withdrawn_direct_suffix_as_fresh_speech() {
    let mut call = gemini(Strategy::DirectContact);
    let mut out = Output::default();
    let mut packet = personal_packets();
    let mut old = begin_negation(&mut call, &mut out, &mut packet);
    microphone(&mut call, &mut out, 950);
    call.withdraw_gemini_request("x", now(970));
    assert_eq!(quiet(&mut call, &mut out, &mut old, 1002), Step::Over);

    microphone(&mut call, &mut out, 1100); // Still the original burst.
    words(&mut call, &mut out, 2100, "archive ");
    microphone(&mut call, &mut out, 3200); // Too late to separate these words.
    words(&mut call, &mut out, 3210, "the report");
    let mut route = start(&mut call, &mut out, "y", 3211);
    assert_eq!(quiet(&mut call, &mut out, &mut route, 4210), Step::Over);
    assert!(call.begun().is_empty());
    assert_eq!(
        out.voice.last().unwrap()["type"],
        "session.commentary.append"
    );

    // A new callback with more transcript but no new speech still has
    // no independent request, even after a clarification was issued.
    words(&mut call, &mut out, 5300, "archive the report");
    let mut late = start(&mut call, &mut out, "late", 5301);
    assert_eq!(quiet(&mut call, &mut out, &mut late, 6300), Step::Over);
    assert!(call.begun().is_empty() && call.owned().is_empty());
    microphone(&mut call, &mut out, 6500);
    words(&mut call, &mut out, 6510, "Only read the notes.");
    let mut fresh = start(&mut call, &mut out, "fresh", 6511);
    delivered(
        &mut call,
        &mut out,
        &mut fresh,
        7510,
        "Only read the notes.",
    );
}

#[test]
fn fresh_speech_after_withdrawal_still_needs_the_selected_contact() {
    for contact_there in [false, true] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        let mut old = begin_negation(&mut call, &mut out, &mut packet);
        microphone(&mut call, &mut out, 950);
        packet(
            &mut call,
            &mut out,
            970,
            json!({"toolCallCancellation":{"ids":["x"]}}),
        );
        assert_eq!(quiet(&mut call, &mut out, &mut old, 1002), Step::Over);
        reply(&mut call, &mut out, 1200, "Okay");
        microphone(&mut call, &mut out, 2200);
        words(&mut call, &mut out, 2210, "Only check status.");
        let mut next = start(&mut call, &mut out, "fresh", 2220);
        if contact_there {
            delivered(&mut call, &mut out, &mut next, 3210, "Only check status.");
        } else {
            // An available namesake cannot replace a missing pinned contact.
            let roster = json!({
                "agents":[{"session":"other","name":"demo"}],
                "oracle_contact":"demo", "has_internal_primary":true
            });
            let quiet = Fed::Quiet {
                roster: &roster,
                contact_there,
            };
            assert_eq!(
                call.route_step(&mut next, quiet, &[], &mut out, now(3210)),
                Step::Over
            );
            assert!(call.begun().is_empty() && call.owned().is_empty());
            assert_eq!(out.phone.last().unwrap()["type"], "oracle_v2.notice");
            assert_eq!((call.routing(), call.routed_revision()), (0, 2));
        }
    }
}

#[test]
fn gemini_first_function_after_an_ack_cannot_claim_only_the_suffix() {
    for (prefix, continued) in [(2, false), (2, true), (1000, false)] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut packet = personal_packets();
        packet(&mut call, &mut out, 0, json!({"setupComplete":{}}));
        microphone(&mut call, &mut out, 1);
        if prefix < 950 {
            words(&mut call, &mut out, prefix, "Do not ");
            assert!(call.has_unrouted_gemini_input());
        }
        microphone(&mut call, &mut out, 950);
        if prefix > 950 {
            words(&mut call, &mut out, prefix, "Do not ");
        }
        reply(&mut call, &mut out, 1200, "Okay");
        assert_eq!(call.routing(), 0);
        assert!(call.has_unrouted_gemini_input());
        if continued {
            microphone(&mut call, &mut out, 1300);
        }
        clarify_delayed_suffix(&mut call, &mut out, packet);
    }
}

#[test]
fn fresh_speech_after_an_answer_starts_an_independent_direct_request() {
    for stale in [false, true] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let old = stale.then(|| {
            words(&mut call, &mut out, 1, "Check the notes.");
            let route = start(&mut call, &mut out, "x", 2);
            call.withdraw_gemini_request("x", now(3));
            route
        });
        microphone(&mut call, &mut out, 10);
        words(&mut call, &mut out, 20, "What day is it?");
        reply(&mut call, &mut out, 300, "Monday.");
        microphone(&mut call, &mut out, 1300);
        reply(&mut call, &mut out, 1310, " Good morning.");
        words(&mut call, &mut out, 1400, "Only check status.");
        request(&mut call, &mut out, "y", 1401);
        if let Some(mut old) = old {
            assert_eq!(quiet(&mut call, &mut out, &mut old, 2400), Step::Over);
        }
        let mut route = begin_queued(&mut call, &mut out, "y", 2401);
        delivered(&mut call, &mut out, &mut route, 2402, "Only check status.");
        assert!(!call.has_unrouted_gemini_input());
    }
}

#[test]
fn gemini_first_function_between_ack_and_tail_keeps_the_full_request() {
    let mut call = gemini(Strategy::DirectContact);
    let mut out = Output::default();
    microphone(&mut call, &mut out, 1);
    words(&mut call, &mut out, 2, "Do not ");
    microphone(&mut call, &mut out, 950);
    reply(&mut call, &mut out, 1200, "Okay");
    assert_eq!(call.routing(), 0);
    assert!(call.has_unrouted_gemini_input());
    let mut route = start(&mut call, &mut out, "y", 1300);
    // Model the Host retaining the microphone wait before the first function.
    words(&mut call, &mut out, 2100, "archive the report");
    delivered(
        &mut call,
        &mut out,
        &mut route,
        3100,
        "Do not archive the report",
    );
}
