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
    assert_eq!(file["handoff_binding"]["delegation_id"], route.ident());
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

#[test]
fn gemini_direct_ack_cannot_split_a_pending_negation() {
    for ack in [None, Some("Okay"), Some("Ja, jeg hører deg.")] {
        let mut call = gemini(Strategy::DirectContact);
        let mut out = Output::default();
        let mut provider = Gemini::new("model".into(), "voice".into(), 0.);
        provider.send(&json!({"type":"session.start"}), 0.);
        let mut packet = |call: &mut Conversation, out: &mut Output, ms: i64, message| {
            let effects = provider
                .personal_message(message, ms as f64 / 1000., true, || format!("event-{ms}"))
                .unwrap();
            for effect in effects {
                let Effect::Event(event) = effect else {
                    panic!("unexpected effect")
                };
                call.voice(&event, out, now(ms));
            }
        };
        packet(&mut call, &mut out, 0, json!({"setupComplete":{}}));
        microphone(&mut call, &mut out, 1);
        packet(
            &mut call,
            &mut out,
            2,
            json!({
                "serverContent":{"inputTranscription":{"text":"Do not "}},
                "toolCall":{"functionCalls":[{"id":"x","name":"delegate_to_agent",
                    "args":{"request":"archive the report"}}]}
            }),
        );
        let mut route = begin_queued(&mut call, &mut out, "x", 3);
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
    for case in ["fresh", "early", "late", "partial"] {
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
