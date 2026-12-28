mod bounds;
mod drain;
mod finish;
mod guard;
mod order;
mod questions;

use super::*;

fn created() -> Value {
    json!({"type":"session.created","session":{"type":"realtime","model":MODEL,
        "audio":{"output":{"voice":"marin"}}}})
}

fn updated() -> Value {
    confirmed(false)
}

fn confirmed(direct: bool) -> Value {
    let tools = if direct {
        json!([])
    } else {
        json!([{"type":"function","name":"delegate_to_agent"}])
    };
    json!({"type":"session.updated","session":{
        "type":"realtime","model":MODEL, "output_modalities":["audio"], "tools":tools,
        "tool_choice": if direct {"none"} else {"auto"}, "parallel_tool_calls":false,
        "audio":{"input":{"format":{"type":"audio/pcm","rate":24000},
            "turn_detection":{"type":"semantic_vad","create_response":false,"interrupt_response":false},
            "transcription":{"model":"gpt-transcribe"},"noise_reduction":{"type":"far_field"}},
            "output":{"voice":VOICE,"format":{"type":"audio/pcm","rate":24000}}}
    }})
}

fn start(direct: bool, language: Option<&str>) -> Session {
    let mut s = Session::new(direct, language);
    assert!(
        s.send(&json!({"type":"session.start","session":{
            "instructions":"Speak briefly.", "input":[{"text":"History"}],
            "model":"gpt-live-1.1", "audio":{"output":{"voice":"marin"}}
        }}))
        .is_empty()
    );
    s
}

#[test]
fn only_the_confirmed_voice_gets_pcm() {
    let audio = json!({"type":"session.input_audio.append","audio":"AQI=","extra":1});
    let mut s = start(false, Some("nb-NO"));
    assert!(!s.ready());
    assert!(s.send(&audio).is_empty());
    let effects = s.receive(&created(), 0);
    let [Effect::Send(update)] = &effects[..] else {
        panic!()
    };
    assert_eq!(update["type"], "session.update");
    let config = &update["session"];
    assert!(config.get("model").is_none());
    assert_eq!(config["type"], "realtime");
    let instructions = config["instructions"].as_str().unwrap_or_default();
    assert!(instructions.contains("Speak briefly.") && instructions.contains("History"));
    assert_eq!(config["tools"], eleven_tools_schema(false));
    assert_eq!(config["tool_choice"], "auto");
    assert_eq!(config["parallel_tool_calls"], false);
    assert_eq!(config["output_modalities"], json!(["audio"]));
    let pcm = json!({"type":"audio/pcm","rate":24000});
    assert_eq!(
        config["audio"],
        json!({
            "input":{"format":pcm,"noise_reduction":{"type":"far_field"},
                     "transcription":{"model":"gpt-transcribe","languages":["no"]},
                     "turn_detection":{"type":"semantic_vad","eagerness":"medium",
                         "create_response":false,"interrupt_response":false}},
            "output":{"format":pcm,"voice":"cedar"}
        })
    );
    assert!(!s.ready());
    assert!(s.send(&audio).is_empty());
    let mut ack = json!({"type":"session.updated","session":config});
    ack["session"]["model"] = json!(MODEL);
    assert_eq!(
        s.receive(&ack, 2),
        [Effect::Event(json!({"type":"session.started","session":{
        "provider":"openai","model":"gpt-realtime-2.1","voice":"cedar"}}))]
    );
    assert!(s.ready());
    assert!(s.receive(&ack, 3).is_empty());
    assert_eq!(
        s.send(&audio),
        [Effect::Audio(
            json!({"type":"input_audio_buffer.append","audio":"AQI="})
        )]
    );
    assert!(s.send(&json!({"type":"response.create"})).is_empty());
    assert_eq!(
        s.send(&json!({"type":"session.close"})),
        [Effect::Event(
            json!({"type":"session.closed","reason":"client_closed"})
        )]
    );
    assert!(!s.ready());
    assert!(s.send(&audio).is_empty());
}

#[test]
fn a_substituted_transcriber_cannot_authorize_capture() {
    let mut s = start(false, Some("en-GB"));
    let setup = s.receive(&created(), 0);
    let [Effect::Send(update)] = &setup[..] else {
        panic!()
    };
    assert_eq!(
        update["session"]["audio"]["input"]["transcription"],
        json!({"model":"gpt-transcribe","languages":["en"]})
    );
    let mut changed = updated();
    changed["session"]["audio"]["input"]["transcription"]["model"] = json!("gpt-4o-transcribe");
    assert!(
        matches!(&s.receive(&changed, 1)[..], [_, Effect::Event(closed)]
        if closed["reason"] == "invalid_session")
    );
    assert!(!s.ready());
}

#[test]
fn wrong_handshake_or_provider_failure_is_sanitized_and_terminal() {
    for (created_first, event) in [
        (false, updated()),
        (
            false,
            json!({"type":"session.created","session":{"model":"private"}}),
        ),
        (
            true,
            json!({"type":"session.updated","session":{"model":"private","audio":{"output":{"voice":VOICE}}}}),
        ),
        (
            true,
            json!({"type":"session.updated","session":{"model":MODEL}}),
        ),
        (
            true,
            json!({"type":"session.updated","session":{"model":MODEL,"audio":{"output":{"voice":"private"}}}}),
        ),
        (
            true,
            json!({"type":"session.updated","session":{"model":MODEL,"audio":{"output":{"voice":VOICE},"input":{"turn_detection":{"type":"semantic_vad","create_response":true,"interrupt_response":false}}}}}),
        ),
        (true, json!({"type":"error","error":{"message":"private"}})),
    ] {
        let mut s = start(false, None);
        if created_first {
            s.receive(&created(), 0);
        }
        let effects = s.receive(&event, 1);
        assert!(
            matches!(&effects[..], [Effect::Event(error), Effect::Event(closed)]
            if error["type"]=="error" && closed["type"]=="session.closed")
        );
        assert!(!format!("{effects:?}").contains("private"));
        assert!(s.receive(&updated(), 2).is_empty());
        assert!(!s.ready());
        assert!(
            s.send(&json!({"type":"session.input_audio.append","audio":"AQI="}))
                .is_empty()
        );
    }
}

fn ready(direct: bool) -> Session {
    let mut s = start(direct, None);
    s.receive(&created(), 0);
    s.receive(&confirmed(direct), 1);
    assert!(s.ready());
    s
}

fn speech(item: &str) -> Value {
    json!({"type":"input_audio_buffer.speech_started","item_id":item})
}

fn commit(item: &str) -> Value {
    json!({"type":"input_audio_buffer.committed","item_id":item})
}

fn heard(item: &str, text: &str) -> Value {
    json!({"type":"conversation.item.input_audio_transcription.completed",
        "item_id":item, "event_id": format!("heard-{item}"), "transcript":text})
}

fn response(id: &str) -> Value {
    json!({"type":"response.created","response":{"id":id,"status":"in_progress"}})
}

fn audio(id: &str) -> Value {
    json!({"type":"response.output_audio.delta","response_id":id,
        "item_id":"assistant","content_index":0,"delta":"6AM="})
}

fn output_words(id: &str) -> Value {
    json!({"type":"response.output_audio_transcript.delta","response_id":id,
        "event_id":"part","delta":"Hei"})
}

fn call(id: &str) -> Value {
    json!({"type":"function_call","status":"completed","name":"delegate_to_agent",
        "call_id":id,"arguments":r#"{"request":"Find the code"}"#})
}

fn done(id: &str, status: &str, output: Value) -> Value {
    json!({"type":"response.done","event_id":"final","response":{
        "id":id, "status":status, "output":output
    }})
}

fn user_reply(item: &str) -> Effect {
    Effect::Send(json!({"type":"response.create","response":{
        "tool_choice":"auto","metadata":{"oracle_item_id":item}
    }}))
}

fn clarify(item: &str) -> Effect {
    Effect::Send(json!({"type":"response.create","response":{
        "tool_choice":"none","metadata":{"oracle_item_id":item},"instructions":CLARIFY
    }}))
}

fn repeat(item: &str) -> Effect {
    Effect::Send(json!({"type":"response.create","response":{
        "tool_choice":"none","metadata":{"oracle_item_id":item},"instructions":NO_WORDS
    }}))
}

fn audio_complete() -> Effect {
    Effect::Event(json!({"type":"oracle_v2.realtime_audio_complete"}))
}

fn host_reply() -> Effect {
    Effect::Send(json!({"type":"response.create","response":{"tool_choice":"none"}}))
}

fn interrupted() -> Effect {
    Effect::Event(json!({"type":"session.output_audio.interrupted"}))
}

fn cancel(id: &str) -> Effect {
    Effect::Send(
        json!({"type":"response.cancel","response_id":id,"event_id":format!("cancel-{id}")}),
    )
}

fn answering() -> Session {
    let mut s = ready(false);
    assert!(s.receive(&speech("a"), 2).is_empty());
    assert!(
        s.receive(
            &json!({"type":"input_audio_buffer.speech_stopped","item_id":"a"}),
            3
        )
        .is_empty()
    );
    assert_eq!(s.receive(&commit("a"), 4), [user_reply("a")]);
    assert!(s.receive(&commit("a"), 5).is_empty());
    assert!(s.receive(&response("r"), 6).is_empty());
    s
}

#[test]
fn a_short_answer_drains_once_at_final_status_and_preserves_partial_transcripts() {
    let mut s = answering();
    assert!(s.receive(&audio("other"), 7).is_empty());
    assert!(
        s.receive(
            &json!({"type":"response.output_audio.delta","response_id":"r","delta":""}),
            8
        )
        .is_empty()
    );
    assert_eq!(
        s.receive(&audio("r"), 9),
        [Effect::Event(json!({
            "type":"session.output_audio.delta","delta":"6AM="
        }))]
    );
    assert_eq!(
        s.receive(&output_words("r"), 10),
        [Effect::Event(json!({
            "type":"session.output_transcript.delta","event_id":"part",
            "delta":"Hei","start_ms":10,"end_ms":10
        }))]
    );
    for kind in [
        "response.output_audio.done",
        "response.output_audio_transcript.done",
    ] {
        assert!(
            s.receive(
                &json!({"type":kind,"response_id":"r","transcript":"Hei der"}),
                11
            )
            .is_empty()
        );
    }
    let end = done(
        "r",
        "completed",
        json!([{"type":"message","role":"assistant",
        "content":[{"type":"output_audio","transcript":"Hei der"}]}]),
    );
    assert_eq!(
        s.receive(&end, 12),
        [
            Effect::Event(
                json!({"type":"session.output_transcript.delta","event_id":"final",
            "delta":" der","start_ms":12,"end_ms":12})
            ),
            Effect::Event(json!({"type":"oracle_v2.realtime_audio_complete"}))
        ]
    );
    assert!(s.receive(&end, 13).is_empty());
    assert!(s.receive(&audio("r"), 14).is_empty());
    // Final generation does not imply the phone has played the tail.
    assert_eq!(s.receive(&speech("b"), 15), [interrupted()]);
    assert!(s.receive(&speech("b"), 16).is_empty());
}

#[test]
fn local_and_provider_interrupt_drop_the_tail_and_fence_the_next_turn() {
    for local in [true, false] {
        let mut s = answering();
        s.receive(&audio("r"), 7);
        let cut = if local {
            s.hook(Hook::LocalInterrupt)
        } else {
            s.receive(&speech("b"), 8)
        };
        assert_eq!(cut, [interrupted(), cancel("r")]);
        assert!(s.receive(&commit("b"), 9).is_empty());
        for stale in [
            audio("r"),
            output_words("r"),
            heard("a", "old"),
            response("r"),
            done("other", "completed", json!([call("stale")])),
        ] {
            assert!(s.receive(&stale, 10).is_empty());
        }
        // A committed replacement waits until the cancelled response has left
        // the default conversation, even when generation won the cancel race.
        let old = done("r", "completed", json!([call("old")]));
        let next = if local { user_reply("b") } else { clarify("b") };
        assert_eq!(s.receive(&old, 11), [next]);
        assert!(s.receive(&old, 12).is_empty());
        assert!(s.receive(&response("new"), 13).is_empty());
        assert!(
            s.receive(
                &json!({"type":"error","error":{
                    "code":"response_cancel_not_active","event_id":"cancel-r"
                }}),
                14
            )
            .is_empty()
        );
        assert!(s.receive(&audio("r"), 15).is_empty());
        assert!(matches!(&s.receive(&audio("new"),16)[..],
            [Effect::Event(e)] if e["type"]=="session.output_audio.delta"));
        s.receive(&heard("b", "next"), 17);
        // A completed, locally cancelled call ID is still retired.
        assert_eq!(
            s.receive(&done("new", "completed", json!([call("old")])), 18),
            [Effect::Event(
                json!({"type":"oracle_v2.realtime_audio_complete"})
            )]
        );
    }
}

#[test]
fn interrupted_request_is_cancelled_by_id_as_soon_as_it_exists() {
    let mut s = ready(false);
    assert_eq!(s.receive(&commit("a"), 2), [user_reply("a")]);
    assert_eq!(s.hook(Hook::LocalInterrupt), [interrupted()]);
    assert!(s.receive(&speech("b"), 3).is_empty());
    assert!(s.receive(&commit("b"), 4).is_empty());
    assert_eq!(s.receive(&response("r"), 5), [cancel("r")]);
    assert!(s.receive(&audio("r"), 6).is_empty());
    assert_eq!(
        s.receive(&done("r", "cancelled", json!([])), 7),
        [user_reply("b")]
    );
    assert!(s.receive(&response("r"), 8).is_empty());
    assert!(s.receive(&response("r2"), 9).is_empty());
    assert_eq!(
        s.receive(&response("unexpected"), 10),
        [cancel("unexpected")]
    );
    assert!(s.receive(&audio("unexpected"), 11).is_empty());
    assert_eq!(s.receive(&audio("r2"), 12).len(), 1);
}

#[test]
fn the_same_item_must_supply_final_words_and_a_completed_user_response_in_either_order() {
    for tool_first in [true, false] {
        let mut s = answering();
        let input = heard("a", "Finn koden.");
        let finished = done("r", "completed", json!([call("c"), call("c")]));
        for early in [
            json!({"type":"conversation.item.input_audio_transcription.delta","item_id":"a","delta":"Finn"}),
            json!({"type":"response.function_call_arguments.done","response_id":"r","call_id":"c",
                "arguments":r#"{"request":"Find"}"#,"name":"delegate_to_agent"}),
            json!({"type":"response.output_item.done","response_id":"r","item":call("c")}),
            heard("another", "wrong"),
        ] {
            assert!(s.receive(&early, 7).is_empty());
        }
        let words = Effect::Event(json!({"type":"session.input_transcript.delta",
            "event_id":"heard-a","delta":"Finn koden.","start_ms":9,"end_ms":9}));
        let delegation = Effect::Event(json!({"type":"session.delegation.created",
            "delegation":{"id":"c","request":"Find the code"}}));
        if tool_first {
            assert!(s.receive(&finished, 8).is_empty());
            assert!(s.receive(&heard("old", "wrong"), 8).is_empty());
            assert_eq!(s.receive(&input, 9), [words, delegation]);
        } else {
            assert_eq!(s.receive(&input, 9), [words]);
            assert_eq!(s.receive(&finished, 10), [delegation]);
        }
        assert!(s.receive(&input, 11).is_empty());
        assert!(s.receive(&finished, 12).is_empty());
        assert!(s.hook(Hook::DelegationRouting("c".into())).is_empty());
        assert!(
            s.send(&json!({"type":"session.thinking.append","content":"Context"}))
                .is_empty()
        );
        assert!(
            s.hook(Hook::DelegationRouting("unrelated".into()))
                .is_empty()
        );
        assert!(
            s.hook(Hook::DelegationFinished("unrelated".into()))
                .is_empty()
        );
        assert!(
            s.send(&json!({"type":"session.commentary.append","content":"Result"}))
                .is_empty()
        );
        assert_eq!(
            s.hook(Hook::DelegationFinished("c".into())),
            [
                Effect::Send(json!({"type":"conversation.item.create","item":{
                    "type":"function_call_output","call_id":"c","output":"Context\n\nResult"
                }})),
                host_reply()
            ]
        );
        assert!(s.hook(Hook::DelegationFinished("c".into())).is_empty());
        s.receive(&response("followup"), 13);
        let invented = done("followup", "completed", json!([call("c"), call("extra")]));
        assert!(matches!(&s.receive(&invented,14)[..],
            [Effect::Send(v)] if v["item"]["call_id"]=="extra" && v["item"]["type"]=="function_call_output"));
    }
}

#[test]
fn empty_or_failed_transcription_cannot_be_revived_by_a_late_success() {
    for failed in [
        heard("a", "  "),
        heard("a", "\u{1c}\u{1f}"),
        json!({"type":"conversation.item.input_audio_transcription.failed",
        "item_id":"a","transcript":"ignore","error":{"message":"private"}}),
    ] {
        for tool_first in [true, false] {
            let mut s = answering();
            let tool = done("r", "completed", json!([call("c")]));
            let (first, second) = if tool_first {
                (&tool, &failed)
            } else {
                (&failed, &tool)
            };
            assert!(s.receive(first, 7).is_empty());
            let refusal = s.receive(second, 8);
            assert_eq!(refusal, [tool_output("c", NO_WORDS), repeat("a")]);
            assert!(s.receive(&heard("a", "too late"), 9).is_empty());
            assert!(s.receive(&failed, 10).is_empty());
        }
    }
}

#[test]
fn an_interruption_retires_a_tool_still_waiting_for_words() {
    for local in [true, false] {
        let mut s = answering();
        assert!(
            s.receive(&done("r", "completed", json!([call("c")])), 7)
                .is_empty()
        );
        let cut = if local {
            s.hook(Hook::LocalInterrupt)
        } else {
            s.receive(&speech("b"), 8)
        };
        assert!(matches!(cut.last(),Some(Effect::Send(v)) if v["item"]["call_id"]=="c"));
        assert!(
            !cut.iter()
                .any(|e| matches!(e, Effect::Event(v) if v["type"]=="session.delegation.created"))
        );
        assert!(s.receive(&heard("a", "too late"), 9).is_empty());
        assert!(s.receive(&commit("a"), 10).is_empty());
        let next = if local { user_reply("b") } else { clarify("b") };
        assert_eq!(s.receive(&commit("b"), 11), [next]);
        assert!(matches!(&s.receive(&heard("b","fresh"),12)[..],
            [Effect::Event(e)] if e["type"]=="session.input_transcript.delta" && e["delta"]=="fresh"));
    }
}

#[test]
fn direct_contact_uses_only_the_committed_transcript_and_keeps_receipts_quiet() {
    let mut s = start(true, None);
    let effects = s.receive(&created(), 0);
    let [Effect::Send(setup)] = &effects[..] else {
        panic!()
    };
    assert_eq!(setup["session"]["tools"], json!([]));
    assert_eq!(setup["session"]["tool_choice"], "none");
    assert_eq!(
        setup["session"]["audio"]["input"]["transcription"],
        json!({"model":"gpt-transcribe"})
    );
    s.receive(&confirmed(true), 1);
    assert!(s.receive(&speech("b"), 3).is_empty());
    assert!(s.receive(&commit("b"), 6).is_empty());
    let input = heard("b", "Bruk mine ord.");
    let effects = s.receive(&input, 7);
    assert!(matches!(&effects[..], [Effect::Event(t),Effect::Event(d)]
        if t["delta"]=="Bruk mine ord." && d["type"]=="session.delegation.created"
        && d["delegation"]==json!({"id":"realtime-b","request":"Bruk mine ord."})));
    assert!(s.receive(&input, 8).is_empty());
    let id = "realtime-b".to_owned();
    s.hook(Hook::DelegationRouting(id.clone()));
    assert!(
        s.send(&json!({"type":"session.thinking.append","content":"Receipt"}))
            .is_empty()
    );
    assert!(matches!(&s.hook(Hook::DelegationFinished(id))[..],
        [Effect::Send(v)] if v["item"]["type"]=="message"));
    let result = s.send(&json!({"type":"session.commentary.append","content":"Result"}));
    assert!(matches!(&result[..],[Effect::Send(v), reply]
        if v["item"]["type"]=="message" && reply==&host_reply()));
    s.receive(&response("read"), 9);
    let attack = done("read", "completed", json!([call("c")]));
    assert!(matches!(&s.receive(&attack,10)[..], [Effect::Send(v)] if v["item"]["call_id"]=="c"));
}

#[test]
fn stale_routing_can_return_its_result_without_speaking_over_new_work() {
    let mut s = answering();
    s.receive(&heard("a", "first"), 7);
    s.receive(&done("r", "completed", json!([call("first")])), 8);
    s.hook(Hook::DelegationRouting("first".into()));
    s.receive(&speech("b"), 9);
    assert_eq!(s.receive(&commit("b"), 10), [user_reply("b")]);
    let mut second = response("second");
    second["response"]["metadata"] = json!({"oracle_item_id":"b"});
    assert!(s.receive(&second, 11).is_empty());
    assert!(
        s.send(&json!({"type":"session.commentary.append","content":"Older result"}))
            .is_empty()
    );
    let previous = s.hook(Hook::DelegationFinished("first".into()));
    assert!(matches!(&previous[..],[Effect::Send(v)]
        if v["item"]["call_id"]=="first" && v["item"]["output"]=="Older result"));
    // A late completion from the first turn cannot satisfy the second.
    assert!(
        s.receive(&done("second", "completed", json!([call("fresh")])), 12)
            .is_empty()
    );
    assert!(s.receive(&heard("a", "old"), 13).is_empty());
    let fresh = s.receive(&heard("b", "second"), 14);
    assert!(matches!(&fresh[..],[Effect::Event(words),Effect::Event(d)]
        if words["delta"]=="second" && d["delegation"]["id"]=="fresh"));
    // The Host can finish a held route without starting it.
    let held = s.hook(Hook::DelegationFinished("fresh".into()));
    assert!(matches!(&held[..],[Effect::Send(v)]
        if v["item"]["call_id"]=="fresh" && v["item"]["output"]==UNCONFIRMED));
}

#[test]
fn malformed_foreign_or_additional_functions_never_start_a_second_route() {
    let mut s = answering();
    s.receive(&heard("a", "check"), 7);
    let mut foreign = call("foreign");
    foreign["name"] = json!("run_command");
    let mut partial = call("partial");
    partial["status"] = json!("incomplete");
    let mut output = vec![foreign, partial];
    for (i, raw) in [
        "not json",
        r#"{"request":" "}"#,
        r#"["positional"]"#,
        r#"{"request":"one","request":"two"}"#,
        r#"{"request":"one","agent":"other"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = call(&format!("bad-{i}"));
        bad["arguments"] = json!(raw);
        output.push(bad);
    }
    let mut missing = call(" ");
    missing["call_id"] = Value::Null;
    output.extend([missing, call("allowed"), call("allowed"), call("extra")]);
    let effects = s.receive(&done("r", "completed", Value::Array(output)), 8);
    let routes: Vec<_> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Event(e) => Some(&e["delegation"]["id"]),
            Effect::Send(v) => {
                assert_eq!(v["item"]["type"], "function_call_output");
                assert_ne!(v["item"]["call_id"], "allowed");
                None
            }
            Effect::Audio(_) => panic!(),
        })
        .collect();
    assert_eq!(routes, [&json!("allowed")]);
    assert_eq!(effects.len(), 9);
}

#[test]
fn a_busy_voice_takes_one_followup_without_tools_and_does_not_invent_an_audio_end() {
    let mut s = answering();
    let context =
        s.send(&json!({"type":"session.instructions.append","content":"Do not narrate."}));
    assert!(matches!(&context[..], [Effect::Send(v)] if v["item"]["role"]=="system"));
    for part in ["one", "two"] {
        let effect = s.send(&json!({"type":"session.commentary.append","content":part}));
        assert!(matches!(&effect[..],[Effect::Send(v)] if v["type"]=="conversation.item.create"));
    }
    assert_eq!(
        s.receive(&done("r", "completed", json!([])), 7),
        [host_reply()]
    );
    s.receive(&response("reply"), 8);
    assert!(
        s.receive(&done("reply", "completed", json!([])), 9)
            .is_empty()
    );
}

#[test]
fn cancelled_incomplete_and_failed_responses_never_release_a_function_or_completion() {
    for status in ["cancelled", "incomplete", "failed"] {
        let mut s = answering();
        s.receive(&heard("a", "request"), 7);
        s.receive(&audio("r"), 8);
        let mut end = done("r", status, json!([call("c")]));
        end["response"]["status_details"] = json!({"type":status,"error":{"message":"private"}});
        let effects = s.receive(&end, 9);
        match status {
            "cancelled" => assert_eq!(effects, [interrupted()]),
            "incomplete" => assert!(effects.is_empty()),
            _ => {
                assert!(
                    matches!(&effects[..], [Effect::Event(error),Effect::Event(closed)]
                    if error["type"]=="error" && closed["reason"]=="provider_error")
                );
                assert!(!format!("{effects:?}").contains("private"));
                assert!(!s.ready());
                assert!(s.hook(Hook::LocalInterrupt).is_empty());
                assert!(
                    s.send(&json!({"type":"session.commentary.append","content":"ignored"}))
                        .is_empty()
                );
            }
        }
        assert!(s.receive(&audio("r"), 10).is_empty());
        assert!(
            s.receive(&done("r", "completed", json!([call("c")])), 11)
                .is_empty()
        );
    }
}

#[test]
fn contradictory_response_metadata_and_uncorrelated_errors_close_safely() {
    for event in [
        json!({"type":"response.done","response":{"id":"r","status":"completed",
            "output":[call("c")],"metadata":{"oracle_item_id":"private"}}}),
        json!({"type":"error","error":{"code":"response_cancel_not_active",
            "event_id":"private","message":"private"}}),
        json!({"type":"session.updated","session":{"model":MODEL,
            "audio":{"output":{"voice":VOICE,"format":{"type":"audio/pcm","rate":8000}}}}}),
    ] {
        let mut s = answering();
        s.receive(&heard("a", "check"), 7);
        let effects = s.receive(&event, 8);
        assert!(
            matches!(&effects[..],[Effect::Event(error),Effect::Event(end)]
            if error["type"]=="error" && end["type"]=="session.closed")
        );
        assert!(!format!("{effects:?}").contains("private"));
        assert!(!s.ready());
    }
}

#[test]
fn the_host_can_queue_context_during_setup_but_early_speech_and_late_commands_are_inert() {
    let mut s = start(false, None);
    let note =
        json!({"type":"session.commentary.append","content":"Received before the handshake"});
    assert!(s.send(&note).is_empty());
    assert!(s.hook(Hook::LocalInterrupt).is_empty());
    assert!(s.receive(&commit("early"), 0).is_empty());
    assert!(s.receive(&response("early"), 0).is_empty());
    assert!(s.receive(&audio("early"), 0).is_empty());
    s.receive(&created(), 1);
    assert!(
        matches!(&s.receive(&updated(),2)[..], [Effect::Event(started),Effect::Send(context)]
        if started["type"]=="session.started" && context["item"]["type"]=="message")
    );
    assert!(s.receive(&heard("early", "do it"), 3).is_empty());
    s.send(&json!({"type":"session.close"}));
    assert!(s.send(&note).is_empty());
    assert!(s.hook(Hook::DelegationFinished("old".into())).is_empty());
    assert!(s.receive(&json!({"type":"error"}), 4).is_empty());
}

#[test]
fn no_tools_are_offered_when_transcription_fails_while_a_cancel_is_pending() {
    let mut s = answering();
    assert_eq!(s.receive(&speech("b"), 7), [interrupted(), cancel("r")]);
    assert!(s.receive(&commit("b"), 8).is_empty());
    assert!(s.receive(&heard("b", " "), 9).is_empty());
    let effects = s.receive(&done("r", "cancelled", json!([])), 10);
    assert!(
        matches!(&effects[..], [Effect::Send(v)] if v["type"]=="response.create"
        && v["response"]["tool_choice"]=="none" && v["response"]["metadata"]["oracle_item_id"]=="b")
    );
    assert!(s.receive(&heard("b", "late"), 11).is_empty());
}

#[test]
fn a_failed_direct_input_guards_only_its_own_socket_until_restatement() {
    let mut first = ready(true);
    let mut other = ready(true);
    let failed = json!({"type":"conversation.item.input_audio_transcription.failed","item_id":"a"});
    assert!(first.receive(&heard("a", "uncommitted"), 2).is_empty());
    assert!(first.receive(&commit("a"), 3).is_empty());
    assert!(other.receive(&commit("a"), 3).is_empty());
    assert!(matches!(&first.receive(&failed, 4)[..], [Effect::Send(v)]
        if v["response"]["instructions"] == NO_WORDS && v["response"]["tool_choice"] == "none"));
    assert!(first.receive(&heard("a", "late"), 5).is_empty());
    assert!(matches!(&other.receive(&heard("a","valid"),5)[..],
        [Effect::Event(_),Effect::Event(d)] if d["delegation"]["request"]=="valid"));
    assert_eq!(first.receive(&commit("b"), 6), [interrupted()]);
    assert!(first.receive(&failed, 7).is_empty());
    let fragment = heard("b", "send it");
    assert_eq!(
        first.receive(&fragment, 8),
        [transcript("input", &fragment, "send it", 8)]
    );
    assert_eq!(first.receive(&response("repeat"), 9), [cancel("repeat")]);
    assert_eq!(
        first.receive(&done("repeat", "cancelled", json!([])), 10),
        [clarify("b")]
    );
}

#[test]
fn an_incompatible_effective_session_or_response_cannot_deliver_audio() {
    for (direct, overrides) in [
        (true, json!({"tools":eleven_tools_schema(false)})),
        (false, json!({"parallel_tool_calls":true})),
        (false, json!({"output_modalities":["text"]})),
        (false, json!({"tool_choice":"required"})),
    ] {
        let mut s = ready(direct);
        let mut changed = confirmed(direct);
        for (key, value) in overrides.as_object().into_iter().flatten() {
            changed["session"][key.as_str()] = value.clone();
        }
        assert!(
            matches!(&s.receive(&changed,2)[..], [_,Effect::Event(closed)]
            if closed["reason"]=="invalid_session")
        );
        assert!(!s.ready());
    }
    let mut s = ready(false);
    s.receive(&commit("a"), 2);
    let mut bad = response("r");
    bad["response"]["audio"] = json!({"output":{"voice":"marin"}});
    assert!(matches!(&s.receive(&bad,3)[..], [_,Effect::Event(closed)]
        if closed["reason"]=="invalid_session"));
    assert!(s.receive(&audio("r"), 4).is_empty());
}
