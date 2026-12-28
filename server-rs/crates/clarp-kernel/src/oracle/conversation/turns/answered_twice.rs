#![allow(clippy::unwrap_used)]

use super::*;

const NOTE: &str = "You have already spoken to the user since this request.";

#[derive(Default)]
struct Told(Vec<Value>);

impl Wire for Told {
    fn voice(&mut self, event: Value) {
        self.0.push(event);
    }
    fn phone(&mut self, _: Value) {}
    fn hook(&mut self, _: Hook) {}
}

impl Told {
    fn last(&self) -> &str {
        self.0.last().unwrap()["content"].as_str().unwrap()
    }
}

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

fn call(gemini: bool) -> Conversation {
    let mut call = Conversation::begin(
        Begin {
            provider_session: "provider",
            principal: "phone",
            contact: "",
            direct_prefix: "",
            strategy: Strategy::Operator,
            thread: Thread {
                thread_id: "thread",
                saved: &Value::Null,
                work: &[],
                contexts: &[],
                told: &[],
            },
            ids: Ids::new("told-"),
        },
        0,
    );
    if gemini {
        call.use_gemini();
    }
    call
}

fn says(call: &mut Conversation, told: &mut Told, side: &str, words: &str, ms: i64) {
    let event = json!({
        "type": format!("session.{side}_transcript.delta"), "delta": words,
        "event_id": format!("{side}-{ms}"), "start_ms": ms, "end_ms": ms,
    });
    call.voice(&event, told, at(ms));
    if side == "output" {
        sounds(call, told, ms);
    }
}

fn sounds(call: &mut Conversation, told: &mut Told, ms: i64) {
    let sound = json!({"type": "session.output_audio.delta", "delta": "6AM="});
    call.voice(&sound, told, at(ms));
}

fn answer(text: &str, created_at: i64) -> Delegation {
    serde_json::from_value(json!({
        "delegation_id":"work","owner_principal":"phone","trace_id":"trace","client_msg_id":"msg",
        "agent_id":"inside","session":"inside","backend_session_id":"backend",
        "request_text":"Why do leaves turn red?","status":"completed","result_message_id":"reply",
        "result_text":text,"error":"","created_at":created_at,"updated_at":created_at,
        "delivered_at":null
    }))
    .unwrap()
}

#[test]
fn a_voice_that_spoke_after_handing_on_is_told_so_with_the_answer() {
    for (gemini, spoke, noted) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
    ] {
        let (mut call, mut told) = (call(gemini), Told::default());
        says(&mut call, &mut told, "output", "Hello.", 500);
        says(
            &mut call,
            &mut told,
            "input",
            "Why do leaves turn red?",
            1_000,
        );
        if spoke {
            says(&mut call, &mut told, "output", "The green fades.", 1_200);
        }
        call.background.insert("work".to_owned());
        call.pending.push(answer("Chlorophyll breaks down.", 3_000));
        call.ticked(&[], None, &mut told, at(9_000));
        let text = told.last();
        assert_eq!(text.starts_with(NOTE), noted, "{text}");
        assert!(text.ends_with("Chlorophyll breaks down."), "{text}");
    }
}

#[test]
fn what_the_voice_said_to_a_later_question_is_not_taken_for_this_answer() {
    let (mut call, mut told) = (call(true), Told::default());
    says(
        &mut call,
        &mut told,
        "input",
        "Why do leaves turn red?",
        1_000,
    );
    call.routed_revision = call.revision;
    says(&mut call, &mut told, "input", "And what day is it?", 5_000);
    says(&mut call, &mut told, "output", "It is Monday.", 5_200);
    call.pending.push(answer("Chlorophyll breaks down.", 3_000));
    call.ticked(&[], None, &mut told, at(12_000));
    assert!(!told.last().contains(NOTE), "{}", told.last());
}

#[test]
fn the_note_takes_no_word_from_a_long_answer() {
    let (mut call, mut told) = (call(true), Told::default());
    says(
        &mut call,
        &mut told,
        "input",
        "Why do leaves turn red?",
        1_000,
    );
    says(&mut call, &mut told, "output", "One moment.", 1_200);
    let long = "word ".repeat(600);
    let first = relay::result_relay(&answer(&long, 3_000), None).unwrap();
    call.pending.push(answer(&long, 3_000));
    call.ticked(&[], None, &mut told, at(9_000));
    assert!(told.last().starts_with(NOTE));
    assert!(told.last().ends_with(first.chunks()[0].as_str()));
}

#[test]
fn a_silent_turn_cut_by_the_hosts_own_text_does_not_hold_the_rest_of_an_answer() {
    let cut = json!({"type": "session.output_audio.interrupted"});
    for reading in [false, true] {
        let (mut call, mut told) = (call(true), Told::default());
        says(
            &mut call,
            &mut told,
            "input",
            "Why do leaves turn red?",
            1_000,
        );
        call.pending.push(answer(&"word ".repeat(600), 3_000));
        call.ticked(&[], None, &mut told, at(9_000));
        if reading {
            sounds(&mut call, &mut told, 9_400);
        }
        call.voice(&cut, &mut told, at(9_500));
        assert_eq!(call.active_relay().unwrap().held, reading);
        sounds(&mut call, &mut told, 10_000);
        call.tick(&mut told, at(12_000));
        call.ticked(&[], None, &mut told, at(12_000));
        assert_eq!(told.0.len(), if reading { 1 } else { 2 });
    }
}
