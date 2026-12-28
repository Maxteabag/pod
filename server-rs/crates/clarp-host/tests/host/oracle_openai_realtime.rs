use super::*;

const MODEL: &str = "gpt-realtime-2.1";

/// A local socket with the same URL path, key header and setup exchange as
/// the personal connection. Nothing is sent to a hosted speech service.
fn provider() -> (String, std::sync::mpsc::Receiver<End>) {
    providers(1)
}

/// The same for so many calls, one after another.
fn providers(count: usize) -> (String, std::sync::mpsc::Receiver<End>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}", listener.local_addr().unwrap());
    let (connected, calls) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..count {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            #[allow(clippy::result_large_err)]
            let auth = |request: &tungstenite::handshake::server::Request, response| {
                assert_eq!(request.uri().path(), "/v1/realtime");
                assert_eq!(request.uri().query(), Some("model=gpt-realtime-2.1"));
                assert_eq!(
                    request.headers()["authorization"],
                    "Bearer a-key-of-the-test"
                );
                Ok(response)
            };
            let end = End::of(
                tungstenite::accept_hdr(stream, auth).unwrap(),
                Arc::new(|_| None),
            );
            end.says(&json!({"type":"session.created","session":{"id":"test-session","model":MODEL,"type":"realtime"}}));
            connected.send(end).unwrap();
        }
    });
    (address, calls)
}

fn setup(device: &End, provider: &End) -> Value {
    let updated = provider.told_of("session.update", 1);
    let session = &updated[0]["session"];
    assert_eq!(session["type"], "realtime");
    let input = &session["audio"]["input"];
    assert_eq!(input["format"], json!({"type":"audio/pcm","rate":24000}));
    assert_eq!(input["turn_detection"]["type"], "semantic_vad");
    assert_eq!(session["audio"]["output"]["voice"], "cedar");
    assert_eq!(session["audio"]["output"]["format"]["rate"], 24000);
    assert!(device.of_kind("session.started").is_empty());
    // A provider result need not repeat all request-only fields.
    let transcription = &input["transcription"];
    assert_eq!(transcription["model"], "gpt-transcribe");
    assert_eq!(input["turn_detection"]["create_response"], false);
    assert_eq!(input["turn_detection"]["interrupt_response"], false);
    assert_eq!(session["tools"][0]["name"], "delegate_to_agent");
    json!({"model":MODEL, "id":"test-session","type":"realtime","output_modalities":["audio"],
        "audio":{"input":{"format":{"type":"audio/pcm","rate":24000},
                          "turn_detection":{"type":"semantic_vad","create_response":false,"interrupt_response":false},
                          "noise_reduction":{"type":"far_field"},"transcription":transcription},
                 "output":{"format":{"type":"audio/pcm","rate":24000},"voice":"cedar"}},
        "tools":[{"type":"function","name":"delegate_to_agent"}],
        "tool_choice":"auto","parallel_tool_calls":false})
}

fn speech(provider: &End, id: &str, words: &str) {
    provider.says(
        &json!({"type":"input_audio_buffer.speech_started","item_id":id,"audio_start_ms":20}),
    );
    provider
        .says(&json!({"type":"input_audio_buffer.speech_stopped","item_id":id,"audio_end_ms":380}));
    provider.says(&json!({"type":"input_audio_buffer.committed","item_id":id}));
    provider.says(
        &json!({"type":"conversation.item.input_audio_transcription.completed",
        "event_id":format!("heard-{id}"),"item_id":id,"content_index":0,"transcript":words}),
    );
}

fn respond(provider: &End, number: usize, id: &str) {
    let create = &provider.told_of("response.create", number)[number - 1];
    provider.says(&json!({"type":"response.created","response":{
        "id":id,"status":"in_progress","metadata":create["response"]["metadata"]}}));
}

fn pcm(provider: &End, id: &str, audio: &str) {
    provider.says(
        &json!({"type":"response.output_audio.delta","response_id":id,
        "item_id":format!("part-{id}"),"content_index":0,"output_index":0,"delta":audio}),
    );
}

fn opt_in(place: &Place) -> PathBuf {
    let path = place.root.join("oracle.toml");
    std::fs::write(&path, "[oracle]\nopenai_model = \"gpt-realtime-2.1\"\n").unwrap();
    path
}

#[test]
fn openai_realtime_relays_confirmed_audio_and_interrupts_without_leaking_old_pcm() {
    let place = Place::new("oracle-openai-realtime");
    let (address, signals) = provider();
    let router = stand_in_oracle_router();
    let keys = opt_in(&place);
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    let status = host.get("/oracle/status");
    assert_eq!(status["available"], false);
    assert_eq!(status["v2"]["model"], MODEL);
    assert_eq!(status["v2"]["voice"], "cedar");
    assert_eq!(status["v2"]["voice_provider"], "openai");
    assert_eq!(status["v2"]["available"], true);
    let device =
        End::of_a_phone(socket_at(&host, &phone, "/oracle/v2?transcription_language=no").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let session = setup(&device, &voice);
    assert_eq!(
        session["audio"]["input"]["transcription"],
        json!({"model":"gpt-transcribe","languages":["no"]})
    );
    assert_eq!(session["tools"][0]["name"], "delegate_to_agent");
    voice.says(&json!({"type":"session.updated","session":session}));
    let started = device.told_of("session.started", 1);
    assert_eq!(started[0]["session"]["model"], MODEL);
    assert_eq!(started[0]["session"]["provider"], "openai");

    let samples = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(960));
    device.says(&json!({"type":"session.input_audio.append","audio":samples}));
    assert_eq!(
        voice.told_of("input_audio_buffer.append", 1)[0]["audio"],
        samples
    );
    // Done can arrive before the provider's speech-start event. Do not
    // depend on an open microphone to supply trailing silence.
    for _ in 0..2 {
        device.says(&json!({"type":"session.input_audio.append","audio":samples}));
    }
    voice.told_of("input_audio_buffer.append", 3);
    device.says(&json!({"type":"oracle_v2.input_ended","item_id":"not-authority"}));
    device.says(&json!({"type":"oracle_v2.input_ended"}));
    voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"vad-first"}));
    let end = &voice.told_of("input_audio_buffer.commit", 1)[0];
    assert!(end.get("item_id").is_none());
    voice.says(&json!({"type":"input_audio_buffer.committed","item_id":"first"}));
    voice.says(
        &json!({"type":"conversation.item.input_audio_transcription.completed",
        "event_id":"heard-first","item_id":"first","content_index":0,"transcript":"Si hei."}),
    );
    assert_eq!(
        device.told_of("session.input_transcript.delta", 1)[0]["delta"],
        "Si hei."
    );
    respond(&voice, 1, "turn-1");
    pcm(&voice, "turn-1", &samples);
    assert_eq!(
        device.told_of("session.output_audio.delta", 1)[0]["delta"],
        samples
    );
    let tag = "b97f315f-29CC-4ac7-B3DC-028a6047e210";
    device.says(&json!({"type":"oracle_v2.interrupt","interrupt_id":tag,"ignored":"test"}));
    assert_eq!(
        voice.told_of("response.cancel", 1)[0]["response_id"],
        "turn-1"
    );
    device.told_of("oracle_v2.playback_flush", 1);
    device.told_of("oracle_v2.quiet", 1);
    let ack = device.told_of("oracle_v2.interrupt_ack", 1);
    assert_eq!(
        ack,
        vec![json!({"type":"oracle_v2.interrupt_ack","interrupt_id":tag})]
    );
    let frames = device.told();
    let receipt = frames
        .iter()
        .position(|f| f["type"] == "oracle_v2.interrupt_ack")
        .unwrap();
    assert_eq!(frames[receipt - 2]["type"], "oracle_v2.playback_flush");
    assert_eq!(frames[receipt - 1]["type"], "oracle_v2.quiet");
    assert!(!voice.told().iter().any(|v| v.to_string().contains(tag)));
    pcm(&voice, "turn-1", &samples);
    voice.says(&json!({"type":"response.done","response":{"id":"turn-1","status":"cancelled"}}));

    speech(&voice, "second", "Si ha det.");
    device.told_of("session.input_transcript.delta", 2);
    respond(&voice, 2, "turn-2");
    let fresh = clarp_kernel::python::b64encode(&[0xd0, 0x07].repeat(960));
    // Identical audio with a fresh event ID is an additional frame.
    // Re-delivery of the original event must not play it a second time.
    for id in ["audio-a", "audio-a", "audio-b"] {
        voice.says(&json!({"type":"response.output_audio.delta","response_id":"turn-2",
            "item_id":"part-turn-2","content_index":0,"output_index":0,"event_id":id,"delta":fresh}));
    }
    voice.says(&json!({"type":"response.output_audio.done","response_id":"turn-2","item_id":"part-turn-2","content_index":0}));
    voice.says(&json!({"type":"response.done","response":{"id":"turn-2","status":"completed","output":[]}}));
    let received = device.told_of("session.output_audio.delta", 3);
    assert_eq!(received[1]["delta"], fresh);
    assert_eq!(received[2]["delta"], fresh);
    device.told_of("oracle_v2.quiet", 2);
    device.says(&json!({"type":"session.close"}));
    device.ends();
    assert_eq!(voice.of_kind("input_audio_buffer.commit").len(), 1);
    assert_eq!(device.of_kind("session.output_audio.delta").len(), 3);
    assert_eq!(device.of_kind("oracle_v2.quiet").len(), 2);
    assert!(
        device
            .of_kind("oracle_v2.realtime_audio_complete")
            .is_empty()
    );
    assert!(device.of_kind("error").is_empty());
}

#[test]
fn openai_realtime_requires_owner_selection_and_matching_acknowledgement() {
    let place = Place::new("oracle-openai-realtime-ack");
    let (address, signals) = provider();
    let keys = place.root.join("oracle.toml");
    std::fs::write(&keys, "[oracle]\nvoice_provider = \"openai\"\n").unwrap();
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    let status = host.get("/oracle/status");
    assert_ne!(status["v2"]["model"], MODEL);
    assert!(host.get("/oracle/voice-provider").get("openai").is_none());
    // An owner file change affects the next call. It never rewrites the
    // general Live model or the availability of the classic transport.
    opt_in(&place);
    assert_eq!(host.get("/oracle/status")["v2"]["model"], MODEL);
    let device = End::of_a_phone(socket_at(&host, &phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let mut session = setup(&device, &voice);
    session["model"] = json!("different-model");
    voice.says(&json!({"type":"session.updated","session":session}));
    device.told_of("error", 1);
    device.ends();
    assert!(device.of_kind("session.started").is_empty());
    assert!(voice.of_kind("input_audio_buffer.append").is_empty());
    assert!(voice.of_kind("response.create").is_empty());
}

#[test]
fn openai_realtime_hands_one_confirmed_request_to_the_oracle_router() {
    let place = Place::new("oracle-openai-realtime-route");
    let (address, signals) = provider();
    let router = stand_in_oracle_router();
    router.wants(json!([{"type":"message","content":[
        {"type":"output_text","text":"Den fiktive koden er FURU."}
    ]}]));
    let keys = opt_in(&place);
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    let device = End::of_a_phone(socket_at(&host, &phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let session = setup(&device, &voice);
    voice.says(&json!({"type":"session.updated","session":session}));
    device.told_of("session.started", 1);
    device.says(&json!({"type":"oracle_v2.preferences","earcons":false}));
    device.told_of("oracle_v2.preferences", 1);
    voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"utterance"}));
    voice.says(&json!({"type":"input_audio_buffer.committed","item_id":"utterance"}));
    respond(&voice, 1, "request");
    let finished = json!({"type":"response.done","response":{
        "id":"request","status":"completed","metadata":{"oracle_item_id":"utterance"},
        "output":[{"type":"function_call","name":"delegate_to_agent","call_id":"question",
        "status":"completed","arguments":"{\"request\":\"Finn den fiktive koden\"}"}]
    }});
    voice.says(&finished);
    voice.says(&finished);
    // The result arrived before the transcript. The router must see the
    // speaker's actual words once, even if both events are delivered twice.
    let heard = "Kan du finne den fiktive koden?";
    let input = json!({"type":"conversation.item.input_audio_transcription.completed",
        "event_id":"transcript","item_id":"utterance","transcript":heard,
        "languages":[{"code":"no"}]});
    voice.says(&input);
    voice.says(&input);
    assert_eq!(
        device.told_of("session.input_transcript.delta", 1)[0]["delta"],
        heard
    );
    let (auth, question) = router.question(0);
    assert_eq!(auth, "Bearer a-key-of-the-test");
    assert!(question.to_string().contains(heard));
    let reply = voice.told_of("response.create", 2);
    assert_eq!(reply[1]["response"]["tool_choice"], "none");
    let outputs: Vec<_> = voice
        .of_kind("conversation.item.create")
        .into_iter()
        .filter(|event| event["item"]["type"] == "function_call_output")
        .collect();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["item"]["call_id"], "question");
    assert!(
        outputs[0]["item"]["output"]
            .as_str()
            .unwrap()
            .contains("FURU")
    );
    device.says(&json!({"type":"session.close"}));
    device.ends();
    assert_eq!(router.asked.lock().unwrap().len(), 1);
    assert_eq!(device.of_kind("session.input_transcript.delta").len(), 1);
    assert!(device.of_kind("error").is_empty());
}

#[test]
fn missing_gemini_credentials_do_not_change_the_fallback_model() {
    let place = Place::new("oracle-realtime-fallback");
    let keys = opt_in(&place);
    let ordinary = stand_in_oracle_voice();
    let host = place.start_without(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &ordinary.address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
        ],
        &["GEMINI_API_KEY"],
    );
    assert_eq!(host.get("/oracle/status")["v2"]["model"], MODEL);
    assert_eq!(
        host.ask(
            "POST",
            "/oracle/voice-provider",
            Some(&json!({"provider":"gemini"}))
        )
        .0,
        200
    );
    let next = host.get("/oracle/status");
    assert_eq!(next["v2"]["voice_provider"], "openai");
    assert_eq!(next["v2"]["model"], "gpt-live-1.2");
    let (phone, _) = pair(&host, "Full phone", "full");
    let device = End::of_a_phone(socket_at(&host, &phone, "/oracle/v2").unwrap());
    let started = ordinary.call(0).told_of("session.start", 1);
    assert_eq!(started[0]["session"]["model"], next["v2"]["model"]);
    device.told_of("session.started", 1);
    device.says(&json!({"type":"session.close"}));
    device.ends();
}

#[test]
fn openai_realtime_routes_only_the_correction_after_an_interrupted_transcript() {
    let place = Place::new("oracle-realtime-correction");
    let keys = opt_in(&place);
    let (address, signals) = provider();
    let router = stand_in_oracle_router();
    router.wants(json!([{"type":"message","content":[{"type":"output_text","text":"I will only prepare a draft."}]}]));
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    let device = End::of_a_phone(socket_at(&host, &phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let session = setup(&device, &voice);
    voice.says(&json!({"type":"session.updated","session":session}));
    device.told_of("session.started", 1);
    speech(&voice, "a", "Send the report.");
    respond(&voice, 1, "old");
    pcm(
        &voice,
        "old",
        &clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(960)),
    );
    device.told_of("session.output_audio.delta", 1);
    speech(&voice, "b", "Save a local draft instead.");
    assert_eq!(voice.told_of("response.cancel", 1)[0]["response_id"], "old");
    voice.says(&json!({"type":"response.done","response":{
        "id":"old","status":"cancelled","output":[]}}));
    respond(&voice, 2, "current");
    voice.says(&json!({"type":"response.done","response":{
        "id":"current","status":"completed","metadata":{"oracle_item_id":"b"},
        "output":[{"type":"function_call","name":"delegate_to_agent","call_id":"draft",
        "status":"completed","arguments":"{\"request\":\"Save a draft\"}"}]}}));
    let (_, question) = router.question(0);
    let request: Value = serde_json::from_str(question["input"].as_str().unwrap()).unwrap();
    let latest = request["current_user_requests"].as_array().unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0]["text"], "Save a local draft instead.");
    assert_eq!(request["conversation"][0]["text"], "Send the report.");
    let result = voice.told_of("conversation.item.create", 1);
    assert_eq!(result[0]["item"]["call_id"], "draft");
    assert!(device.of_kind("oracle_v2.realtime_input").is_empty());
    assert!(
        device
            .of_kind("session.input_transcript.delta")
            .iter()
            .all(|v| v.get("source_item").is_none())
    );
    device.says(&json!({"type":"session.close"}));
    device.ends();
    assert_eq!(router.asked.lock().unwrap().len(), 1);
}

#[test]
fn an_unresolved_first_clause_blocks_the_second_clause_until_restatement() {
    let place = Place::new("oracle-realtime-overlap");
    let keys = opt_in(&place);
    let (address, signals) = provider();
    let router = stand_in_oracle_router();
    router.wants(
        json!([{"type":"message","content":[{"type":"output_text","text":"I will look it up."}]}]),
    );
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    let device = End::of_a_phone(socket_at(&host, &phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let session = setup(&device, &voice);
    voice.says(&json!({"type":"session.updated","session":session}));
    device.told_of("session.started", 1);
    voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"lead"}));
    voice.says(&json!({"type":"input_audio_buffer.committed","item_id":"lead"}));
    respond(&voice, 1, "first");
    voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"tail"}));
    assert_eq!(
        voice.told_of("response.cancel", 1)[0]["response_id"],
        "first"
    );
    voice.says(&json!({"type":"response.done","response":{
        "id":"first","status":"cancelled","output":[]}}));
    voice.says(&json!({"type":"input_audio_buffer.committed","item_id":"tail"}));
    for (item, words) in [("lead", "Do not"), ("tail", "archive the report.")] {
        voice.says(
            &json!({"type":"conversation.item.input_audio_transcription.completed",
            "item_id":item,"event_id":format!("heard-{item}"),"transcript":words}),
        );
    }
    let declined = &voice.told_of("response.create", 2)[1]["response"];
    assert_eq!(declined["tool_choice"], "none");
    assert_eq!(declined["metadata"]["oracle_item_id"], "tail");
    respond(&voice, 2, "clarify");
    // Completed status alone cannot prove the question reached the
    // audio relay. Exercise a real, audible 40 ms PCM16 packet.
    let samples = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(960));
    pcm(&voice, "clarify", &samples);
    device.told_of("session.output_audio.delta", 1);
    // Even a function returned despite tool_choice cannot route this fragment.
    let finish = |response: &str, item: &str, id: &str, words: &str| {
        voice.says(&json!({"type":"response.done","response":{
            "id":response,"status":"completed","metadata":{"oracle_item_id":item},
            "output":[{"type":"function_call","name":"delegate_to_agent","call_id":id,
            "status":"completed","arguments":json!({"request":words}).to_string()}]}}));
    };
    finish("clarify", "tail", "rejected", "Archive the report");
    let refused = voice.told_of("conversation.item.create", 1);
    assert_eq!(refused[0]["item"]["call_id"], "rejected");
    assert!(router.asked.lock().unwrap().is_empty());
    speech(&voice, "restated", "Find the message instead.");
    respond(&voice, 3, "confirmed");
    finish("confirmed", "restated", "find", "Find the message");
    let (_, question) = router.question(0);
    let request: Value = serde_json::from_str(question["input"].as_str().unwrap()).unwrap();
    let latest = request["current_user_requests"].as_array().unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0]["text"], "Find the message instead.");
    let output = voice.told_of("conversation.item.create", 2);
    assert_eq!(output[1]["item"]["call_id"], "find");
    device.says(&json!({"type":"session.close"}));
    device.ends();
    assert_eq!(router.asked.lock().unwrap().len(), 1);
}

/// A call under way with the user's sound in it, on a Host whose voice takes two calls.
fn heard_call(host: &Host, phone: &str, signals: &std::sync::mpsc::Receiver<End>) -> (End, End) {
    let device = End::of_a_phone(socket_at(host, phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let session = setup(&device, &voice);
    voice.says(&json!({"type":"session.updated","session":session}));
    device.told_of("session.started", 1);
    let samples = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(4800));
    device.says(&json!({"type":"session.input_audio.append","audio":samples}));
    voice.told_of("input_audio_buffer.append", 1);
    (device, voice)
}

/// What the voice of the phone's next call is told of the talk before.
fn told_next(host: &Host, phone: &str, signals: &std::sync::mpsc::Receiver<End>) -> String {
    let device = End::of_a_phone(socket_at(host, phone, "/oracle/v2").unwrap());
    let voice = signals.recv_timeout(Duration::from_secs(10)).unwrap();
    let begun = voice.told_of("session.update", 1)[0].to_string();
    device.leaves();
    begun
}

#[test]
fn the_words_a_user_was_saying_when_they_hung_up_are_kept_in_the_oracles_talk() {
    // By a word of the phone, and by a phone that is gone without one.
    for leaves in [false, true] {
        let place = Place::new(if leaves {
            "oracle-drain-lost"
        } else {
            "oracle-drain-close"
        });
        let keys = opt_in(&place);
        let (address, signals) = providers(2);
        let router = stand_in_oracle_router();
        let host = place.start_in(
            "admin",
            &["--speech-keys", keys.to_str().unwrap()],
            &[
                ("CLARP_LIVE_ENDPOINT", &address),
                ("OPENAI_API_KEY", "a-key-of-the-test"),
                ("CLARP_ROUTER_ENDPOINT", &router.address),
            ],
        );
        let (phone, _) = pair(&host, "Full phone", "full");
        let (device, voice) = heard_call(&host, &phone, &signals);
        // Somebody is heard, and has not finished.
        voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"last"}));
        std::thread::sleep(Duration::from_millis(200));
        if leaves {
            device.leaves();
        } else {
            device.says(&json!({"type":"session.close"}));
        }
        // The Host commits what there is, and waits for the words of it.
        voice.told_of("input_audio_buffer.commit", 1);
        assert!(device.of_kind("session.closed").is_empty());
        voice.says(&json!({"type":"input_audio_buffer.committed","item_id":"last"}));
        std::thread::sleep(Duration::from_millis(300));
        let words = "Move the invented meeting to nine.";
        let heard = json!({"type":"conversation.item.input_audio_transcription.completed",
            "event_id":"heard-last","item_id":"last","content_index":0,"transcript":words});
        voice.says(&heard);
        voice.says(&heard);
        voice.ends();
        if !leaves {
            device.ends();
            let told = device.told();
            let at = |kind: &str| told.iter().position(|said| said["type"] == kind);
            assert!(at("session.input_transcript.delta") < at("session.closed"));
            assert_eq!(device.of_kind("session.input_transcript.delta").len(), 1);
            assert_eq!(
                device.of_kind("session.closed")[0]["reason"],
                "client_closed"
            );
            assert!(device.of_kind("error").is_empty());
        }
        // Nobody answers them, and nothing is done for them.
        assert!(voice.of_kind("response.create").is_empty());
        assert!(router.asked.lock().unwrap().is_empty());
        let next = told_next(&host, &phone, &signals);
        assert_eq!(next.matches(words).count(), 1, "{next}");
    }
}

#[test]
fn a_voice_that_never_says_what_it_heard_holds_up_no_hangup() {
    let place = Place::new("oracle-drain-silent");
    let keys = opt_in(&place);
    let (address, signals) = providers(2);
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("CLARP_LIVE_ENDPOINT", &address),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
        ],
    );
    let (phone, _) = pair(&host, "Full phone", "full");
    // Nobody was heard at all, and then somebody whose words never come.
    for heard in [false, true] {
        let (device, voice) = heard_call(&host, &phone, &signals);
        if heard {
            voice.says(&json!({"type":"input_audio_buffer.speech_started","item_id":"last"}));
            std::thread::sleep(Duration::from_millis(200));
        }
        let began = Instant::now();
        device.says(&json!({"type":"session.close"}));
        let closed = device.told_of("session.closed", 1);
        // Before the phone gives up on it, five seconds after it hung up.
        assert!(
            began.elapsed() < Duration::from_millis(4500),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(closed[0]["reason"], "client_closed");
        device.ends();
        assert!(device.of_kind("error").is_empty());
        assert_eq!(
            voice.of_kind("input_audio_buffer.commit").len(),
            usize::from(heard)
        );
    }
}
