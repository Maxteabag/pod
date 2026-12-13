#![allow(clippy::unwrap_used)]

use super::*;
use futures_util::FutureExt;
use serde_json::json;
use std::future::{pending, ready};

fn part(text: &str) -> Value {
    json!({"type":"session.commentary.append","event_id":"event-1","content":text})
}

fn openai(direct: bool) -> realtime::Session {
    let mut voice = realtime::Session::openai(direct, None);
    voice.send(&json!({"type":"session.start","session":{}}));
    let created = json!({"type":"session.created","session":{
        "type":"realtime","model":clarp_oracle::realtime::MODEL
    }});
    let setup = voice.receive(&created);
    let [Effect::Send(update)] = setup.as_slice() else {
        panic!("missing setup")
    };
    let mut ack = json!({"type":"session.updated","session":update["session"]});
    ack["session"]["model"] = json!(clarp_oracle::realtime::MODEL);
    voice.receive(&ack);
    assert!(voice.ready_for_readouts());
    voice
}

#[tokio::test]
async fn only_the_context_write_counts_even_if_response_creation_fails() {
    let parts = [part("The report is ready.")];
    let write = ReadoutWrite::Append("event-1".into());
    let mut receipt = ReadoutReceipt::new(&write, &parts);
    let mut voice = openai(true);
    let effects = voice.send(&parts[0]);
    let [Effect::Send(item), Effect::Send(speak)] = effects.as_slice() else {
        panic!("expected a context item and response.create")
    };
    assert_eq!(speak["type"], "response.create");
    assert!(
        write_frame(item, Some(&mut receipt), pending::<Result<(), ()>>())
            .now_or_never()
            .is_none()
    );
    assert!(!receipt.written);
    assert!(
        write_frame(item, Some(&mut receipt), ready(Err(())))
            .await
            .is_err()
    );
    assert!(!receipt.written);
    write_frame(speak, Some(&mut receipt), ready(Ok::<_, ()>(())))
        .await
        .unwrap();
    assert!(!receipt.written);
    write_frame(item, Some(&mut receipt), ready(Ok::<_, ()>(())))
        .await
        .unwrap();
    assert!(
        write_frame(speak, Some(&mut receipt), ready(Err(())))
            .await
            .is_err()
    );
    assert!(receipt.written);

    let mut receipt = ReadoutReceipt::new(&write, &parts);
    let transfer = async {
        write_frame(item, Some(&mut receipt), ready(Ok::<_, ()>(()))).await?;
        write_frame(speak, Some(&mut receipt), pending::<Result<(), ()>>()).await
    };
    assert!(transfer.now_or_never().is_none());
    assert!(receipt.written);
}

#[test]
fn an_operator_function_must_contain_the_staged_words_even_with_the_right_id() {
    let mut voice = openai(false);
    voice.receive(&json!({"type":"input_audio_buffer.committed","item_id":"a"}));
    voice.receive(
        &json!({"type":"conversation.item.input_audio_transcription.completed",
        "item_id":"a","transcript":"Read the report."}),
    );
    voice.receive(&json!({"type":"response.created","response":{"id":"r","status":"in_progress"}}));
    voice.receive(&json!({"type":"response.done","response":{
        "id":"r","status":"completed","output":[{
            "type":"function_call","name":"delegate_to_agent","call_id":"outer",
            "arguments":r#"{"request":"Read it"}"#
        }]
    }}));
    voice.hook(Hook::DelegationRouting("outer".into()));
    let write = ReadoutWrite::Function("outer".into());
    let parts = [part("first result"), part("  "), part("another result")];
    let mut receipt = ReadoutReceipt::new(&write, &parts);
    for event in &parts {
        assert!(voice.send(event).is_empty());
    }
    let effects = voice.hook(Hook::DelegationFinished("outer".into()));
    let Some(Effect::Send(item)) = effects.first() else {
        panic!("missing function output")
    };
    let mut wrong = item.clone();
    wrong["item"]["call_id"] = json!("other");
    receipt.observe(&wrong);
    for text in [
        "Unconfirmed.",
        "first result",
        "another result\n\nfirst result",
        "unrelated first result\n\nanother result",
        "first result + another result",
        "first result\n\nanother result trailing",
        "first result\n\nmissing\n\nanother result",
    ] {
        let mut incomplete = item.clone();
        incomplete["item"]["output"] = json!(text);
        receipt.observe(&incomplete);
    }
    assert!(!receipt.written);
    receipt.observe(item);
    assert!(receipt.written);
}

#[test]
fn gemini_reports_function_and_standalone_context_separately() {
    let mut voice = Gemini::new("model".into(), "voice".into(), 0.);
    voice.message(&json!({"setupComplete":{}}), 1., String::new);
    voice.message(
        &json!({"toolCall":{"functionCalls":[
            {"id":"outer","name":"delegate_to_agent"}
        ]}}),
        2.,
        String::new,
    );
    voice.routing("outer");
    let parts = [part("One result.")];
    assert!(voice.send(&parts[0], 3.).is_empty());
    let function = voice.finished("outer");
    let [Effect::Send(response)] = function.as_slice() else {
        panic!("missing function response")
    };
    let manual = ReadoutWrite::Function("outer".into());
    let mut receipt = ReadoutReceipt::new(&manual, &parts);
    let automatic = voice.send(&parts[0], 4.);
    let [Effect::Send(content)] = automatic.as_slice() else {
        panic!("missing client content")
    };
    receipt.observe(content);
    assert!(!receipt.written);
    receipt.observe(response);
    assert!(receipt.written);
    let append = ReadoutWrite::Append("event-1".into());
    let mut receipt = ReadoutReceipt::new(&append, &parts);
    receipt.observe(response);
    assert!(!receipt.written);
    receipt.observe(content);
    assert!(receipt.written);
}

#[test]
fn ordinary_appends_need_their_event_and_eleven_context_needs_the_right_body() {
    let parts = [part("One result.")];
    let append = ReadoutWrite::Append("event-1".into());
    let mut receipt = ReadoutReceipt::new(&append, &parts);
    let mut wrong = parts[0].clone();
    wrong["event_id"] = json!("event-2");
    receipt.observe(&wrong);
    assert!(!receipt.written);
    receipt.observe(&parts[0]);
    assert!(receipt.written);

    let mut voice = realtime::Session::eleven("model", "voice", true);
    voice.send(&json!({"type":"session.start","session":{}}));
    voice.receive(&json!({"type":"session.updated","session":{"model":"model"}}));
    let mut receipt = ReadoutReceipt::new(&append, &parts);
    let effects = voice.send(&parts[0]);
    let Some(Effect::Send(item)) = effects.first() else {
        panic!("missing user context")
    };
    let mut wrong = item.clone();
    wrong["item"]["content"][0]["text"] = json!("Unrelated context");
    receipt.observe(&wrong);
    assert!(!receipt.written);
    receipt.observe(item);
    assert!(receipt.written);
}

#[test]
fn prior_context_must_end_at_a_frame_boundary_and_an_append_must_be_exact() {
    let parts = [part("staged")];
    let write = ReadoutWrite::Function("tool".into());
    let mut receipt = ReadoutReceipt::new(&write, &parts);
    let mut data = json!({"type":"conversation.item.create","item":{
        "type":"function_call_output","call_id":"tool","output":"unstaged"
    }});
    receipt.observe(&data);
    assert!(!receipt.written);
    data["item"]["output"] = json!("earlier\n\nstaged");
    receipt.observe(&data);
    assert!(receipt.written);

    let append = ReadoutWrite::Append("event-1".into());
    let mut receipt = ReadoutReceipt::new(&append, &parts);
    receipt.observe(&part("earlier\n\nstaged"));
    assert!(!receipt.written);
    receipt.observe(&part("staged"));
    assert!(receipt.written);
}
