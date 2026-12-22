#![allow(clippy::unwrap_used, clippy::expect_used)]
use clarp_kernel::oracle::gemini::{Effect, Gemini, SETUP_SECONDS, healthy, setup_complete};
use serde_json::{Value, json};

#[test]
fn a_personal_setup_ack_can_carry_metadata_but_no_work_or_error() {
    assert!(setup_complete(&json!({"setupComplete":{}})));
    assert!(setup_complete(&json!({
        "setupComplete":{"sessionId":"session"},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"next"},
        "usageMetadata":{}
    })));
    for wrong in [json!(null), json!(false), json!(1), json!("ok"), json!([])] {
        let ack = json!({"setupComplete":wrong});
        assert!(!setup_complete(&ack));
        let mut voice = Gemini::new("model".into(), "voice".into(), 0.);
        voice.send(&json!({"type":"session.start"}), 0.);
        assert!(voice.message(&ack, 1., String::new).is_empty());
        assert!(!voice.began);
    }
    for other in [
        "error",
        "goAway",
        "toolCall",
        "toolCallCancellation",
        "serverContent",
    ] {
        assert!(!setup_complete(&json!({"setupComplete":{}, (other):{}})));
    }
}

#[test]
fn the_second_voice_matches_each_step_of_the_reference() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/oracle-gemini-vectors.json")).unwrap();
    let mut count = 0;
    for story in fixture["stories"].as_array().unwrap() {
        let mut voice = Gemini::new(
            story["model"].as_str().unwrap().into(),
            story["voice"].as_str().unwrap().into(),
            1000.,
        );
        voice.languages = serde_json::from_value(story["languages"].clone()).unwrap();
        let mut now = 1000.;
        let mut ids = 0;
        let mut failed = None;
        let mut connection = 0;
        let mut connected = true;
        let mut broken = false;
        let mut hung_up = vec![];
        for step in story["steps"].as_array().unwrap() {
            count += 1;
            let context = format!("{} step {count}", story["name"]);
            let mut sent = vec![];
            let mut events = vec![];
            let mut flags = vec![];
            let mut error = false;
            let mut effects = vec![];
            match step["do"].as_str().unwrap() {
                "lost" => {
                    if !voice.began {
                        failed = Some(now);
                    }
                }
                "wait" => now += step["seconds"].as_f64().unwrap(),
                "interrupt" => voice.interrupt(),
                "routing" => voice.routing(step["id"].as_str().unwrap()),
                "finished" => effects = voice.finished(step["id"].as_str().unwrap()),
                "breaks" => broken = true,
                "send" => {
                    effects = voice.send(&step["event"], now);
                    if voice.closed && connected {
                        connected = false;
                        hung_up.push(connection);
                    }
                }
                "message" => {
                    let began = voice.began;
                    effects = voice.message(&step["message"], now, || {
                        ids += 1;
                        format!("{ids:032x}")
                    });
                    if voice.began && !began {
                        failed = None;
                    }
                }
                "resume" => {
                    if let Some(setup) = voice.resume_setup() {
                        if connected {
                            hung_up.push(connection);
                        }
                        connected = false;
                        let says = step["says"].as_array().unwrap();
                        if says.first() == Some(&json!("unreachable")) {
                            error = true;
                        } else {
                            connection += 1;
                            sent.push(json!({"on":connection,"message":setup}));
                            for v in says {
                                if voice.accept_setup(v).unwrap() {
                                    connected = true;
                                    break;
                                }
                                if v[0] == "wait" {
                                    now += v[1].as_f64().unwrap();
                                }
                            }
                            if connected {
                                events.push(voice.resumed(step["reason"].as_str().unwrap()));
                            } else {
                                error = true;
                            }
                        }
                    }
                    if !error {
                        assert_eq!(
                            step["resumed"],
                            connected && !events.is_empty(),
                            "{context}"
                        );
                    }
                }
                other => panic!("unknown action {other}"),
            }
            for effect in effects {
                let audio = matches!(effect, Effect::Audio(_));
                match effect {
                    Effect::Send(message) | Effect::Audio(message) => {
                        flags.push(audio);
                        if !connected {
                            continue;
                        }
                        if broken {
                            broken = false;
                            error = !(audio && voice.may_drop_audio());
                        } else {
                            sent.push(json!({"on":connection,"message":message}));
                        }
                    }
                    Effect::Event(event) => events.push(event),
                }
            }
            assert_eq!(json!(sent), step["sent"], "{context}");
            // The recorded implementation replayed audio from an interrupted
            // packet immediately after flushing it. Preserve every other event.
            let mut expected = step["events"].clone();
            if step["message"]["serverContent"]["interrupted"] == true
                && step["message"]["serverContent"]["modelTurn"].is_object()
            {
                let recorded = expected.as_array_mut().unwrap();
                let interruption = recorded
                    .iter()
                    .position(|event| event["type"] == "session.output_audio.interrupted")
                    .unwrap();
                let discarded = recorded.remove(interruption + 1);
                assert_eq!(discarded["type"], "session.output_audio.delta");
                assert_eq!(
                    discarded["delta"],
                    step["message"]["serverContent"]["modelTurn"]["parts"][0]["inlineData"]["data"]
                );
            }
            assert_eq!(json!(events), expected, "{context}");
            assert_eq!(json!(flags), step["asked_to_send"], "{context}");
            assert_eq!(step["began"], voice.began, "{context}");
            assert_eq!(step["closed"], voice.closed, "{context}");
            assert_eq!(step["connections"], connection + 1, "{context}");
            assert_eq!(step["hung_up"], json!(hung_up), "{context}");
            assert_eq!(step["due"], voice.due(now), "{context}");
            assert_eq!(step["taken_up_by"], json!(voice.handle()), "{context}");
            assert_eq!(step["used"], voice.usage(now), "{context}");
            assert_eq!(step["well"], healthy(now, failed), "{context}");
            assert_eq!(error, !step["raised"].is_null(), "{context}");
        }
    }
    for story in fixture["well"].as_array().unwrap() {
        let mut failed = None;
        for step in story.as_array().unwrap() {
            let at = step["at"].as_f64().unwrap();
            match step["do"].as_str() {
                Some("fails") => failed = Some(at),
                Some("begins") => failed = None,
                _ => {}
            }
            assert_eq!(step["well"], healthy(at, failed));
        }
    }
    assert_eq!(
        fixture["setup_within_seconds"].as_f64(),
        Some(SETUP_SECONDS as f64)
    );
    assert_eq!(count, 384);
}

fn setup() -> Gemini {
    let mut voice = Gemini::new("model".into(), "voice".into(), 0.);
    let start = json!({"type":"session.start"});
    voice.send(&start, 0.);
    voice
}

fn received(voice: &mut Gemini, frame: Value) -> Vec<Effect> {
    voice
        .personal_message(frame, 1., true, String::new)
        .unwrap()
}

fn request(id: &str) -> Value {
    json!({
        "serverContent":{"inputTranscription":{"text":"words"}},
        "toolCall":{"functionCalls":[{
            "id":id,"name":"delegate_to_agent","args":{"request":"words"}
        }]}
    })
}

#[test]
fn a_personal_replay_cannot_replace_a_live_answer_or_restore_a_cancelled_one() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    for cancelled in [false, true] {
        let id = if cancelled { "cancelled" } else { "ordinary" };
        let call = request(id);
        let first = received(&mut voice, call.clone());
        assert!(
            matches!(first.as_slice(), [Effect::Event(words), Effect::Event(work)]
            if words["type"] == "session.input_transcript.delta"
                && work["type"] == "session.delegation.created" && work["delegation"]["id"] == id)
        );
        assert!(voice.request_current(id));
        voice.routing(id);
        let part = json!({"type":"session.commentary.append","content":"collected answer"});
        assert!(voice.send(&part, 1.).is_empty());
        if cancelled {
            let cancel = json!({"toolCallCancellation":{"ids":[id]}});
            assert!(received(&mut voice, cancel).is_empty());
        }
        assert!(received(&mut voice, call.clone()).is_empty());
        assert_eq!(voice.request_current(id), !cancelled);
        let answer = voice.finished(id);
        if cancelled {
            // Collected text has no write of its own. Retiring its personal
            // function must not give it a second life as a new user turn.
            assert!(answer.is_empty());
        } else {
            let [Effect::Send(out)] = answer.as_slice() else {
                panic!("expected one answer");
            };
            let response = &out["toolResponse"]["functionResponses"][0];
            assert_eq!(response["id"], id);
            assert_eq!(response["response"]["result"], "collected answer");
        }
        assert!(!voice.request_current(id));
        assert!(received(&mut voice, call).is_empty());
        assert!(voice.finished(id).is_empty());
    }
}

#[test]
fn a_cancelled_personal_function_keeps_only_call_instructions_as_silent_context() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    received(&mut voice, request("x"));
    voice.routing("x");
    for (kind, content) in [
        ("thinking", "A private detail."),
        ("instructions", "Handoff narration is off."),
        ("commentary", "A short answer."),
    ] {
        let event = json!({"type":format!("session.{kind}.append"),"content":content});
        assert!(voice.send(&event, 2.).is_empty());
    }
    received(&mut voice, json!({"toolCallCancellation":{"ids":["x"]}}));
    let effects = voice.finished("x");
    let [Effect::Send(out)] = effects.as_slice() else {
        panic!("only the independent instruction should remain");
    };
    assert_eq!(
        *out,
        json!({"clientContent":{
            "turns":[{"role":"user","parts":[{"text":"[Host, context] Handoff narration is off."}]}],
            "turnComplete":false
        }})
    );
    assert!(voice.finished("x").is_empty());
}

#[test]
fn same_packet_or_earlier_cancellation_wins_before_any_words_or_work_reach_routing() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    let mut vetoed = request("x");
    let mixed = request("mixed");
    vetoed["toolCall"]["functionCalls"]
        .as_array_mut()
        .unwrap()
        .push(mixed["toolCall"]["functionCalls"][0].clone());
    vetoed["toolCallCancellation"] = json!({"ids":["x","later"]});
    assert!(received(&mut voice, vetoed).is_empty());
    for id in ["x", "later", "mixed"] {
        assert!(received(&mut voice, request(id)).is_empty());
        assert!(!voice.request_current(id));
        assert!(voice.finished(id).is_empty());
    }
    let mut batch = request("new");
    let new = request("new")["toolCall"]["functionCalls"][0].clone();
    let old = request("x")["toolCall"]["functionCalls"][0].clone();
    batch["toolCall"]["functionCalls"] = json!([old, new, new]);
    let allowed = received(&mut voice, batch);
    assert!(
        matches!(allowed.as_slice(), [Effect::Event(_), Effect::Event(call)]
        if call["delegation"]["id"] == "new")
    );
}

#[test]
fn a_correction_can_withdraw_work_but_an_interrupted_proposal_cannot_route() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    received(&mut voice, request("active"));
    let correction = json!({
        "toolCallCancellation":{"ids":["active"]},
        "serverContent":{"inputTranscription":{"text":"Do not"}}
    });
    let effects = received(&mut voice, correction);
    assert!(!voice.request_current("active"));
    assert!(matches!(effects.as_slice(), [Effect::Event(words)]
        if words["type"] == "session.input_transcript.delta" && words["delta"] == "Do not"));

    let mut interrupted = request("interrupted");
    interrupted["serverContent"]["interrupted"] = json!(true);
    let effects = received(&mut voice, interrupted);
    assert!(matches!(effects.as_slice(), [Effect::Event(e)]
        if e["type"] == "session.output_audio.interrupted"));
    assert!(received(&mut voice, request("interrupted")).is_empty());
    let mut error = request("failed");
    error["error"] = json!({"code":400});
    assert!(
        voice
            .personal_message(error, 1., true, String::new)
            .is_err()
    );
    assert!(!voice.request_current("failed"));
}

#[test]
fn only_a_confirmed_string_handle_makes_a_personal_connection_resumable() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    let update = |yes: Value, handle: Value| json!({"sessionResumptionUpdate":{"resumable":yes,"newHandle":handle}});
    received(&mut voice, update(json!(true), json!(1)));
    received(&mut voice, update(json!("false"), json!("not-confirmed")));
    assert!(!voice.may_drop_audio());
    assert!(voice.resume_setup().is_none());
    received(&mut voice, update(json!(true), json!("usable")));
    received(&mut voice, update(json!(true), json!(" ")));
    assert_eq!(
        voice.resume_setup().unwrap()["setup"]["sessionResumption"]["handle"],
        "usable"
    );
}

#[test]
fn rejected_and_retired_identities_stay_retired_across_a_provider_replacement() {
    let mut voice = setup();
    assert!(received(&mut voice, request("early")).is_empty());
    let ack = json!({"setupComplete":{},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"handle"}});
    received(&mut voice, ack.clone());
    received(&mut voice, request("old"));
    voice.routing("old");
    voice.retire_input();
    assert!(voice.finished("old").is_empty());
    assert!(
        voice
            .personal_message(request("held"), 1., false, String::new)
            .unwrap()
            .is_empty()
    );
    assert!(voice.resume_setup().is_some());
    assert!(!voice.accept_setup(&request("during")).unwrap());
    assert!(voice.accept_setup(&ack).unwrap());
    voice.resumed("connection_lost");
    for id in ["early", "old", "held", "during"] {
        assert!(received(&mut voice, request(id)).is_empty());
        assert!(!voice.request_current(id));
    }
    assert_eq!(received(&mut voice, request("new")).len(), 2);
}

#[test]
fn a_duplicate_drops_only_input_and_a_cancellation_during_replacement_still_counts() {
    let mut voice = setup();
    let ack = json!({"setupComplete":{},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"handle"}});
    received(&mut voice, ack.clone());
    let mut packet = request("x");
    received(&mut voice, packet.clone());
    packet["serverContent"]["outputTranscription"] = json!({"text":"still playing"});
    packet["serverContent"]["turnComplete"] = json!(true);
    packet["usageMetadata"] = json!({"thoughtsTokenCount":10});
    let effects = received(&mut voice, packet);
    assert!(matches!(effects.as_slice(),
        [Effect::Event(usage), Effect::Event(words), Effect::Event(done)]
            if usage["type"] == "session.usage.updated"
                && words["type"] == "session.output_transcript.delta"
                && done["type"] == "oracle_v2.gemini_audio_complete"));
    assert!(voice.request_current("x"));
    assert!(voice.resume_setup().is_some());
    let cancel = json!({"toolCallCancellation":{"ids":["x"]}});
    assert!(!voice.accept_setup(&cancel).unwrap());
    assert!(!voice.request_current("x"));
    assert!(voice.accept_setup(&ack).unwrap());
    voice.resumed("go_away");
    assert!(received(&mut voice, request("x")).is_empty());
    assert!(voice.finished("x").is_empty());
}

#[test]
fn a_full_identity_set_never_evicts_an_old_id_or_publishes_a_partial_batch() {
    let mut voice = setup();
    received(&mut voice, json!({"setupComplete":{}}));
    let ids: Vec<_> = (0..16_383).map(|n| n.to_string()).collect();
    let cancel = json!({"toolCallCancellation":{"ids":ids}});
    assert!(received(&mut voice, cancel).is_empty());
    let mut batch = request("last");
    batch["toolCall"]["functionCalls"]
        .as_array_mut()
        .unwrap()
        .push(request("overflow")["toolCall"]["functionCalls"][0].clone());
    assert!(
        voice
            .personal_message(batch, 1., true, String::new)
            .is_err()
    );
    assert!(!voice.request_current("last"));
    assert!(received(&mut voice, request("0")).is_empty());
}
