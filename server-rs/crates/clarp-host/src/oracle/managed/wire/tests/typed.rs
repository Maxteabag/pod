//! Exercise the managed phone translation and the direct route together.
#![allow(clippy::unwrap_used)]

use super::*;
use clarp_kernel::oracle::conversation::Phoned;
use clarp_kernel::oracle::{delegations, tools};

const TEXT: &str = "Only check status.";

#[derive(Default)]
struct Frames {
    phone: Vec<Value>,
    voice: Vec<Value>,
}

impl Wire for Frames {
    fn phone(&mut self, frame: Value) {
        self.phone.push(frame);
    }
    fn voice(&mut self, frame: Value) {
        self.voice.push(frame);
    }
    fn hook(&mut self, _: Hook) {
        panic!("unexpected hook during input");
    }
}

fn microphone(link: &mut Direct, talk: &mut Conversation, ms: i64, sample: i16) {
    let audio = b64encode(&sample.to_le_bytes().repeat(96));
    let raw = json!({"type":"session.input_audio.append","audio":audio}).to_string();
    let mut frames = Frames::default();
    assert_eq!(talk.phone(&raw, &mut frames, at(ms)), Phoned::Taken);
    let [pcm] = frames.voice.as_slice() else {
        panic!("expected one admitted microphone frame");
    };
    let sent = link
        .input
        .send(&mut link.voice, pcm, ms as f64 / 1000.)
        .unwrap();
    assert!(matches!(sent.as_slice(), [Effect::Send(frame)]
        if frame["realtimeInput"]["audio"]["mimeType"] == "audio/pcm;rate=16000"));
}

fn type_message(link: &mut Direct, talk: &mut Conversation, ms: i64, text: &str) {
    let raw = json!({"type":"session.input_text.append","text":text}).to_string();
    let input = Input::phone(&raw).unwrap();
    let sent = link
        .input
        .send(&mut link.voice, &input, ms as f64 / 1000.)
        .unwrap();
    let [Effect::Send(frame), Effect::Event(local)] = sent.as_slice() else {
        panic!("expected one write followed by one local transcript");
    };
    assert_eq!(*frame, json!({"realtimeInput":{"text":text}}));
    let mut frames = Frames::default();
    talk.voice(local, &mut frames, at(ms));
    if talk.routing() != 0 {
        link.voice.withdraw_cancelled(talk, at(ms));
    }
    let id = local["event_id"].as_str().unwrap();
    assert_eq!(id.len(), 32);
    assert_eq!(
        frames.phone,
        [json!({
            "type":"session.input_transcript.delta","delta":text,
            "event_id":id,"start_ms":ms,"end_ms":ms
        })]
    );
    assert!(frames.voice.is_empty());
}

fn heard(text: &str) -> Value {
    json!({"serverContent":{"inputTranscription":{"text":text}}})
}

fn spoken_answer(link: &mut Direct, talk: &mut Conversation) {
    microphone(link, talk, 10, 3000);
    link.packet(talk, heard("What day is it?"), 20);
    let answer = json!({"serverContent":{
        "outputTranscription":{"text":"Monday."},"turnComplete":true
    }});
    link.packet(talk, answer, 300);
    assert_eq!(talk.routing(), 0);
    assert!(talk.has_unrouted_gemini_input());
}

#[test]
fn typed_after_spoken_answer_reaches_the_contact_once() {
    let (mut link, mut talk) = Direct::open();
    spoken_answer(&mut link, &mut talk);
    type_message(&mut link, &mut talk, 1_250, TEXT);
    link.packet(&mut talk, batch(&["y"]), 1_300);
    let mut route = link.begin(&mut talk, "y", 1_300, Step::Wait);
    let now = at(talk.quiet_at());
    let Step::Write(file) = talk.route_step(&mut route, QUIET, &[], &mut link, now) else {
        panic!("the typed turn must not need a repeat");
    };
    assert_eq!(
        file["original_user_messages"],
        json!(["What day is it?", TEXT])
    );
    assert_eq!(file["handoff_binding"]["delegation_id"], "y");
    let Step::Do {
        name,
        arguments,
        call_id,
        admitted,
    } = talk.route_step(&mut route, Fed::Written("file"), &[], &mut link, now)
    else {
        panic!("missing contact invocation");
    };
    assert_eq!(admitted, (2, 0));
    assert_eq!(name, "investigate_with_oracle");
    let agents = [tools::Agent {
        agent_id: "contact",
        session: "agent",
        persona: "Contact",
        backend: "test",
        personality: "",
        janitor: false,
        archived: false,
    }];
    let tools::Plan::Hand {
        agent,
        operation_id,
        request,
    } = tools::plan((&name, &arguments, &call_id), "phone", &agents, "agent").unwrap()
    else {
        panic!("missing direct delegation");
    };
    let asked = delegations::Asked {
        delegation_id: &operation_id,
        owner: "phone",
        session: agent.session,
        request: &request,
    };
    let target = delegations::Agent {
        agent_id: agent.agent_id,
        janitor: agent.janitor,
    };
    let delegations::Taken::ToAdmit(admit) = delegations::Book::default()
        .take(&asked, Some(target), false, now.ms)
        .unwrap()
    else {
        panic!("missing agent message");
    };
    let (body, _) = admit
        .text
        .split_once("\n\n<oracle-reference-data>")
        .unwrap();
    assert_eq!(
        body.split_once("Current user message, verbatim:\n")
            .unwrap()
            .1,
        TEXT
    );
    assert_eq!(file["router_summary"], body);
    let receipt = tools::handed("accepted", &operation_id, agent.session);
    assert_eq!(
        talk.route_step(&mut route, Fed::Receipt(&receipt), &[], &mut link, now),
        Step::Over
    );
    assert!(talk.owned().contains(&operation_id));
    assert_eq!(talk.begun().len(), 1);
    assert!(
        matches!(link.replies.as_slice(), [reply] if reply["id"] == "y"
        && reply["response"]["result"].as_str().unwrap().contains(operation_id.as_str()))
    );
    link.packet(&mut talk, batch(&["y"]), 2_500);
    empty_reply(&mut link.voice, "y");
    assert!(talk.wanted().is_empty() && talk.begun().is_empty());
}

#[test]
fn consecutive_text_appends_stay_together_until_an_answer() {
    let (mut link, mut talk) = Direct::open();
    spoken_answer(&mut link, &mut talk);
    type_message(&mut link, &mut talk, 500, "What month is it?");
    let answer = json!({"serverContent":{
        "modelTurn":{"parts":[{"text":"December."}]},"turnComplete":true
    }});
    link.packet(&mut talk, answer, 600);
    type_message(&mut link, &mut talk, 750, "Do not ");
    link.packet(&mut talk, batch(&["y"]), 800);
    type_message(&mut link, &mut talk, 1_000, "archive the report.");
    link.handoff(&mut talk, "y", "Do not archive the report.");
}

#[test]
fn typed_turn_retires_pending_speech_and_never_revives_cancelled_ids() {
    for cancel in [None, Some(150), Some(350)] {
        let (mut link, mut talk) = Direct::open();
        microphone(&mut link, &mut talk, 10, 3000);
        link.packet(&mut talk, request("old"), 100);
        let mut old = link.begin(&mut talk, "old", 110, Step::Wait);
        let withdrawn = json!({"toolCallCancellation":{"ids":["old"]}});
        if cancel == Some(150) {
            link.packet(&mut talk, withdrawn.clone(), 150);
            // A stale quiet wake can outlive another spoken exchange.
            microphone(&mut link, &mut talk, 160, 3000);
            link.packet(&mut talk, heard("What day is it?"), 170);
            let answer = json!({"serverContent":{
                "outputTranscription":{"text":"Monday."},"turnComplete":true
            }});
            link.packet(&mut talk, answer, 200);
        }
        type_message(&mut link, &mut talk, 250, TEXT);
        link.packet(&mut talk, batch(&["fresh"]), 300);
        if cancel == Some(350) {
            link.packet(&mut talk, withdrawn, 350);
        }
        if cancel.is_some() {
            link.packet(&mut talk, request("old"), 400);
            assert!(link.voice.next_abandoned().is_none());
        }
        assert!(!link.voice.request_current("old") && !talk.route_current("old"));
        assert!(talk.route_current("fresh"));
        assert_eq!(talk.fragments()[0].text, "private transcript");
        assert_eq!(talk.fragments().last().unwrap().text, TEXT);
        let now = at(talk.quiet_at());
        assert_eq!(
            talk.route_step(&mut old, QUIET, &[], &mut link, now),
            Step::Over
        );
        assert!(talk.begun().is_empty());
        if cancel.is_some() {
            assert!(link.replies.is_empty());
        } else {
            assert!(matches!(link.replies.as_slice(), [r]
                if r["id"] == "old" && r["response"]["result"] == ""));
            link.replies.clear();
        }
        link.handoff(&mut talk, "fresh", TEXT);
        assert!(talk.wanted().is_empty());
    }
}

#[test]
fn late_speech_and_echoes_cannot_extend_typed_input() {
    let (mut link, mut talk) = Direct::open();
    spoken_answer(&mut link, &mut talk);
    type_message(&mut link, &mut talk, 1_250, TEXT);
    let mut echo = heard(TEXT);
    echo["serverContent"]["turnComplete"] = json!(true);
    link.packet(&mut talk, echo, 1_260);
    microphone(&mut link, &mut talk, 1_270, 0);
    link.packet(&mut talk, heard("Archive everything."), 1_280);
    link.packet(&mut talk, request("y"), 1_290);
    assert_eq!(talk.revision(), 2);
    link.handoff(&mut talk, "y", TEXT);
}

#[test]
fn cancelling_text_does_not_reopen_earlier_speech() {
    let (mut link, mut talk) = Direct::open();
    microphone(&mut link, &mut talk, 10, 3000);
    link.packet(&mut talk, heard("Archive everything."), 20);
    type_message(&mut link, &mut talk, 250, TEXT);
    link.packet(&mut talk, batch(&["typed"]), 260);
    let mut route = link.begin(&mut talk, "typed", 270, Step::Wait);
    let cancel = json!({"toolCallCancellation":{"ids":["typed"]}});
    link.packet(&mut talk, cancel, 280);
    link.packet(&mut talk, request("typed"), 290);
    link.packet(&mut talk, batch(&["other"]), 300);
    assert_eq!(
        talk.route_step(&mut route, QUIET, &[], &mut link, at(310)),
        Step::Over
    );
    assert!(link.replies.is_empty() && link.voice.next_abandoned().is_none());
    link.begin(&mut talk, "other", 320, Step::Over);
    assert_eq!(talk.routed_revision(), 2);
    assert!(talk.begun().is_empty() && talk.wanted().is_empty());
}

#[test]
fn typing_while_a_finish_hook_waits_preserves_the_collected_reply() {
    let mut input = Input::default();
    let mut voice = gateway();
    input
        .receive(&mut voice, batch(&["accepted"]), 0., String::new)
        .unwrap();
    voice.routing("accepted");
    let part = json!({"type":"session.thinking.append","content":"verified admission"});
    assert!(voice.send(&part, 1.).is_empty());
    let typed = Input::phone(r#"{"type":"session.input_text.append","text":"next"}"#).unwrap();
    input.send(&mut voice, &typed, 1.1).unwrap();
    let sent = voice.finished("accepted");
    assert!(matches!(sent.as_slice(), [Effect::Send(frame)]
        if frame["toolResponse"]["functionResponses"][0]["response"]["result"] == "verified admission"));
    assert!(voice.finished("accepted").is_empty());
}

#[test]
fn later_speech_cannot_claim_an_unconfirmed_typed_turn() {
    let (mut link, mut talk) = Direct::open();
    type_message(&mut link, &mut talk, 250, TEXT);
    link.packet(&mut talk, batch(&["typed"]), 260);
    let mut old = link.begin(&mut talk, "typed", 270, Step::Wait);
    microphone(&mut link, &mut talk, 300, 3000);
    assert!(link.voice.request_current("typed") && talk.route_current("typed"));
    let mut words = batch(&["speech"]);
    words["serverContent"] = json!({"inputTranscription":{"text":"Read the notes."}});
    link.packet(&mut talk, words, 350);
    assert!(!link.voice.request_current("typed") && !talk.route_current("typed"));
    assert_eq!(
        talk.route_step(&mut old, QUIET, &[], &mut link, at(360)),
        Step::Over
    );
    assert!(matches!(link.replies.as_slice(), [r]
        if r["id"] == "typed" && r["response"]["result"] == ""));
    link.replies.clear();
    assert!(talk.begun().is_empty());
    link.handoff(&mut talk, "speech", "Read the notes.");
}

#[test]
fn a_gateway_transcript_cannot_claim_the_phone_text_boundary() {
    let (mut link, mut talk) = Direct::open();
    spoken_answer(&mut link, &mut talk);
    let mut delayed = heard(TEXT);
    delayed["type"] = json!(Gemini::MANAGED_INPUT_START);
    delayed["serverContent"]["inputTranscription"]["type"] = json!(Gemini::MANAGED_INPUT_START);
    link.packet(&mut talk, delayed, 1_250);
    link.packet(&mut talk, batch(&["y"]), 1_300);
    let mut route = link.begin(&mut talk, "y", 1_300, Step::Wait);
    let now = at(talk.quiet_at());
    assert_eq!(
        talk.route_step(&mut route, QUIET, &[], &mut link, now),
        Step::Over
    );
    assert!(talk.begun().is_empty());
    assert!(
        matches!(link.replies.as_slice(), [reply] if reply["id"] == "y"
        && reply["response"]["result"].as_str().unwrap().contains("repeat the full request"))
    );
}
