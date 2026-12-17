use super::*;
use clarp_kernel::oracle::{GEMINI_DUPLEX_MODEL, GEMINI_LIVE_MODEL, GEMINI_MODEL, GEMINI_MODELS};
use clarp_kernel::python::{b64decode, b64encode};

const PICKER: &str = "/oracle/voice-provider";

#[test]
fn oracle_gemini_model_choices_persist_and_advertise_contract_260() {
    let place = Place::new("oracle-gemini-picker");
    let env = [
        ("GEMINI_API_KEY", "fixture-gemini"),
        ("OPENAI_API_KEY", "fixture-openai"),
    ];
    {
        let host = place.start_in("admin", &[], &env);
        let info = host.get("/server-info");
        assert_eq!(info["contract"]["host"], 260);
        for feature in ["oracle_gemini_models", "oracle_live_video"] {
            assert!(
                info["capabilities"]["features"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(feature))
            );
        }
        assert_eq!(host.get(PICKER)["gemini"]["models"], json!(GEMINI_MODELS));
        assert_eq!(host.get(PICKER)["gemini"]["model"], GEMINI_MODEL);
        for model in GEMINI_MODELS {
            let (status, choice) = host.ask(
                "PUT",
                PICKER,
                Some(&json!({"provider":"gemini","model":model})),
            );
            assert_eq!(status, 200, "{choice}");
            assert_eq!(choice["gemini"]["model"], model);
        }
        for model in [json!("foreign"), Value::Null, json!({"name":GEMINI_MODEL})] {
            assert_eq!(
                host.ask(
                    "PUT",
                    PICKER,
                    Some(&json!({"provider":"gemini","model":model}))
                )
                .0,
                400
            );
        }
        let (status, choice) = host.ask("POST", PICKER, Some(&json!({"provider":"gemini"})));
        assert_eq!(status, 200);
        assert_eq!(choice["gemini"]["model"], GEMINI_DUPLEX_MODEL);
        assert_eq!(
            host.ask("PUT", PICKER, Some(&json!({"provider":"openai"})))
                .0,
            200
        );
    }
    let host = place.start_in("admin", &[], &env);
    assert_eq!(host.get(PICKER)["gemini"]["model"], GEMINI_DUPLEX_MODEL);
    let (status, choice) = host.ask("PUT", PICKER, Some(&json!({"provider":"gemini"})));
    assert_eq!(status, 200);
    assert_eq!(choice["gemini"]["model"], GEMINI_DUPLEX_MODEL);
    assert_eq!(host.get("/oracle/status")["v2"]["text_input"], false);
}

fn upstream(duplex: bool, legs: usize) -> (String, std::sync::mpsc::Receiver<End>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}/upstream", listener.local_addr().unwrap());
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..legs {
            let (stream, _) = listener.accept().unwrap();
            let answers: Answers = Arc::new(move |event| {
                if !duplex {
                    return event.get("setup").map(|_| json!({"setupComplete":{}}));
                }
                match event["event_type"].as_str()? {
                    "interaction.create" => Some(
                        json!({"event_type":"interaction.created","interaction_id":"live-call"}),
                    ),
                    "interaction.connect" => Some(json!({"event_type":"interaction.connected"})),
                    "interaction.complete" => {
                        Some(json!({"event_type":"interaction.completed","usage":{
                            "total_audio_seconds":12,"total_audio_video_seconds":3
                        }}))
                    }
                    _ => None,
                }
            });
            send.send(End::of(tungstenite::accept(stream).unwrap(), answers))
                .unwrap();
        }
    });
    (address, recv)
}

fn received(end: &End, test: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let messages = end.told();
        if let Some(message) = messages.iter().find(|v| test(v)) {
            return message.clone();
        }
        assert!(
            Instant::now() < deadline,
            "messages: {:?}",
            messages.iter().map(brief).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn select(host: &Host, model: &str) {
    let (status, choice) = host.ask(
        "PUT",
        PICKER,
        Some(&json!({"provider":"gemini","model":model})),
    );
    assert_eq!(status, 200, "{choice}");
}

#[test]
fn oracle_gemini_live_1_loopback_forwards_audio_and_video() {
    let place = Place::new("oracle-gemini-bidi");
    let (address, calls) = upstream(false, 1);
    let host = place.start_in(
        "admin",
        &[],
        &[
            ("CLARP_GEMINI_LIVE_ENDPOINT", &address),
            ("GEMINI_API_KEY", "fixture-gemini"),
            ("OPENAI_API_KEY", "fixture-openai"),
        ],
    );
    select(&host, GEMINI_LIVE_MODEL);
    let (key, _) = pair(&host, "Phone", "full");
    let device = End::of_a_phone(socket_at(&host, &key, "/oracle/realtime").unwrap());
    let provider = calls.recv_timeout(Duration::from_secs(10)).unwrap();
    let setup = received(&provider, |v| v["setup"].is_object());
    assert_eq!(setup["setup"]["model"], "models/gemini-live-1");
    let started = &device.told_of("session.started", 1)[0]["session"];
    assert_eq!(started["video"], true);
    assert!(started.get("duplex").is_none());
    let pcm = b64encode(&[0xE8, 0x03].repeat(960));
    device.says(&json!({"type":"session.input_video.append","image":"AAAA".repeat(131_073)}));
    device.says(&json!({"type":"session.input_video.append","image":"eA=="}));
    assert_eq!(
        received(&provider, |v| v["realtimeInput"]["video"].is_object()),
        json!({"realtimeInput":{"video":{"data":"eA==","mimeType":"image/jpeg"}}})
    );
    device.says(&json!({"type":"session.input_audio.append","audio":pcm}));
    assert_eq!(
        received(&provider, |v| v["realtimeInput"]["audio"].is_object())["realtimeInput"]["audio"]
            ["data"],
        pcm
    );
    provider.says(&json!({"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":pcm}}]}}}));
    assert_eq!(
        device.told_of("session.output_audio.delta", 1)[0]["delta"],
        pcm
    );
    assert!(device.of_kind("oracle_v2.notice").is_empty());
    device.says(&json!({"type":"session.close"}));
    device.ends();
}

#[test]
fn oracle_gemini_duplex_loopback_keeps_audio_and_delegates_across_reconnect() {
    let place = Place::new("oracle-gemini-duplex");
    let (address, calls) = upstream(true, 2);
    let router = stand_in_oracle_router();
    let host = place.start_in(
        "admin",
        &[],
        &[
            ("CLARP_GEMINI_INTERACTIONS_ENDPOINT", &address),
            ("GEMINI_API_KEY", "fixture-gemini"),
            ("OPENAI_API_KEY", "fixture-openai"),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
        ],
    );
    select(&host, GEMINI_DUPLEX_MODEL);
    let (key, _) = pair(&host, "Phone", "full");
    let device = End::of_a_phone(socket_at(&host, &key, "/oracle/v2").unwrap());
    let provider = calls.recv_timeout(Duration::from_secs(10)).unwrap();
    let setup = received(&provider, |v| v["event_type"] == "interaction.create");
    assert_eq!(setup["tools"][0]["name"], "delegate_to_agent");
    let started = &device.told_of("session.started", 1)[0]["session"];
    assert_eq!(started["model"], GEMINI_DUPLEX_MODEL);
    assert_eq!(started["duplex"], true);
    assert_eq!(started["video"], true);
    let quiet = b64encode(&[0; 8000]);
    received(&provider, |v| {
        v["event_type"] == "input.audio.append" && v["data"] == quiet
    });
    let pcm = b64encode(&[0xE8, 0x03].repeat(2400));
    device.says(&json!({"type":"session.input_audio.append","audio":pcm}));
    let audio = received(&provider, |v| {
        v["event_type"] == "input.audio.append" && v["data"] != quiet
    });
    assert_eq!(
        b64decode(audio["data"].as_str().unwrap()).unwrap(),
        [0xE8, 0x03].repeat(1600)
    );
    device
        .says(&json!({"type":"session.input_video.append","image":"eA==","mime_type":"image/png"}));
    assert_eq!(
        received(&provider, |v| v["event_type"] == "input.video.append"),
        json!({"event_type":"input.video.append","data":"eA==","mime_type":"image/png"})
    );
    provider.says(&json!({"event_type":"interaction.requires_reconnection"}));
    provider.closes();
    let provider = calls.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        received(&provider, |v| v["event_type"] == "interaction.connect"),
        json!({"event_type":"interaction.connect","id":"live-call"})
    );
    received(&provider, |v| {
        v["event_type"] == "input.audio.append" && v["data"] == quiet
    });
    assert_eq!(device.of_kind("session.started").len(), 1);

    router.wants(json!([{"type":"message","content":[{"type":"output_text","text":"The fixture code is FURU."}]}]));
    provider
        .says(&json!({"event_type":"output.transcript.start","source":"user","transcript_id":"u"}));
    provider.says(
        &json!({"event_type":"output.transcript.start","source":"model","transcript_id":"m"}),
    );
    provider.says(&json!({"event_type":"output.transcript.delta","transcript_id":"u","transcription_type":"interim","text":"draft"}));
    provider.says(&json!({"event_type":"output.transcript.delta","transcript_id":"u","transcription_type":"final","text":"Find the fixture code."}));
    provider.says(&json!({"event_type":"output.transcript.stop","transcript_id":"u"}));
    provider.says(&json!({"event_type":"function_call","call_id":"route","name":"delegate_to_agent","arguments":{"request":"Find the fixture code."}}));
    assert_eq!(
        device.told_of("session.input_transcript.delta", 1)[0]["delta"],
        "Find the fixture code."
    );
    assert!(
        router
            .question(0)
            .1
            .to_string()
            .contains("Find the fixture code.")
    );
    let result = received(&provider, |v| v["event_type"] == "function_result");
    assert_eq!(result["call_id"], "route");
    assert_eq!(result["is_error"], false);
    assert!(
        result["result"].as_str().unwrap().contains("FURU"),
        "{result}"
    );
    device.says(&json!({"type":"oracle_v2.interrupt"}));
    provider.says(&json!({"event_type":"output.transcript.delta","transcript_id":"m","transcription_type":"final","text":"The code is FURU."}));
    provider.says(&json!({"event_type":"output.audio.append","data":pcm}));
    assert_eq!(
        device.told_of("session.output_transcript.delta", 1)[0]["delta"],
        "The code is FURU."
    );
    assert_eq!(
        device.told_of("session.output_audio.delta", 1)[0]["delta"],
        pcm
    );
    assert!(device.of_kind("oracle_v2.playback_flush").is_empty());
    device.says(&json!({"type":"session.close"}));
    received(&provider, |v| v["event_type"] == "interaction.complete");
    let closed = &device.told_of("session.closed", 1)[0];
    assert_eq!(closed["usage"]["provider_usage"]["total_audio_seconds"], 12);
    device.ends();
}
