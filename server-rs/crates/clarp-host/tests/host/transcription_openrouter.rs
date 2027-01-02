//! ElevenLabs Scribe v3 and OpenRouter's engines over the Host's HTTP and provider boundaries.

use serde_json::{Value, json};

use super::{Place, fetch, scribe_stand_in};

#[test]
fn openrouter_and_scribe_v3_hear_a_clip_with_keys_from_the_owners_file() {
    let place = Place::new("speech-openrouter");
    let (router, routed) = scribe_stand_in(r#"{"text":" Det skal funke. ","usage":{"seconds":2}}"#);
    let (scribe, scribed) = scribe_stand_in(r#"{"text":"Open the log.","words":[{"end":1.0}]}"#);
    let keys = place.root.join("owner-config.toml");
    std::fs::write(
        &keys,
        "[openrouter]\napi_key = \"router-key-in-file\"\n\n\
         [elevenlabs]\napi_key = \"eleven-key-in-file\"\n",
    )
    .unwrap();
    let token = "router-token";
    let host = place.start_in(
        token,
        &[
            "--speech-keys",
            keys.to_str().unwrap(),
            "--transcription-engine",
            "openrouter:microsoft/mai-transcribe-2.5",
        ],
        &[
            ("CLARP_OPENROUTER_STT_ENDPOINT", router.as_str()),
            ("CLARP_SCRIBE_ENDPOINT", scribe.as_str()),
            ("OPENROUTER_API_KEY", ""),
            ("ELEVEN_API_KEY", ""),
        ],
    );
    let session = host.new_agent("Maximus");
    let hear = |headers: &[(&str, &str)], clip: &[u8]| -> (u16, Value) {
        let answer = fetch(&host, token, "POST", "/transcribe", headers, clip);
        let said = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
        (answer.status, said)
    };

    // The engine chosen for this Host is MAI-Transcribe 2.5 behind OpenRouter: the clip goes
    // as a form with the model, the routing preference and the file, and no language.
    let (status, said) = hear(&[("Content-Type", "audio/wav")], b"made-up audio");
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["text"], "Det skal funke.");
    let request = routed.lock().unwrap().last().cloned().unwrap();
    let lower = request.to_lowercase();
    assert!(
        lower.contains("authorization: bearer router-key-in-file"),
        "{request}"
    );
    assert!(request.contains("name=\"model\"\r\n\r\nmicrosoft/mai-transcribe-2.5\r\n"));
    assert!(request.contains("name=\"provider\"\r\n\r\n{\"data_collection\":\"deny\"}\r\n"));
    for absent in ["language", "prompt", "response_format"] {
        assert!(
            !request.contains(&format!("name=\"{absent}\"")),
            "{absent}: {request}"
        );
    }
    assert!(
        request
            .contains("filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nmade-up audio\r\n")
    );

    // Another of OpenRouter's engines, asked for by name.
    let (status, said) = hear(
        &[("X-Transcription-Model", "openrouter:elevenlabs/scribe-v3")],
        b"clip",
    );
    assert_eq!(status, 200, "{said}");
    let request = routed.lock().unwrap().last().cloned().unwrap();
    assert!(request.contains("name=\"model\"\r\n\r\nelevenlabs/scribe-v3\r\n"));
    assert_eq!(routed.lock().unwrap().len(), 2);

    // ElevenLabs' own Scribe v3, and v2 beside it for agents that were set to it.
    for model in ["scribe_v3", "scribe_v2"] {
        let named = format!("elevenlabs:{model}");
        let (status, said) = hear(&[("X-Transcription-Model", named.as_str())], b"clip");
        assert_eq!(
            (status, &said["text"]),
            (200, &json!("Open the log.")),
            "{said}"
        );
        let request = scribed.lock().unwrap().last().cloned().unwrap();
        assert!(
            request
                .to_lowercase()
                .contains("xi-api-key: eleven-key-in-file")
        );
        assert!(request.contains(&format!("name=\"model_id\"\r\n\r\n{model}\r\n")));
    }
    assert_eq!(routed.lock().unwrap().len(), 2);

    // An agent that speaks Norwegian and English is heard by OpenRouter, which finds out
    // which of them by itself and is told neither.
    host.post(
        "/transcription-providers",
        json!({
            "agent_languages": { "Maximus": "no,en" },
            "agent_engines": { "Maximus": "openrouter:microsoft/mai-transcribe-2.5" }
        }),
    );
    let (status, said) = hear(&[("X-Transcription-Session", session.as_str())], b"norsk");
    assert_eq!(status, 200, "{said}");
    let request = routed.lock().unwrap().last().cloned().unwrap();
    assert!(request.contains("norsk"));
    assert!(!request.contains("name=\"language\""));

    // What the apps are told: OpenRouter can be used here, its three engines, each of which
    // can hear an agent with a set of languages.
    let (_, settings) = host.ask_as(token, "GET", "/transcription-providers", None);
    let usable: Vec<&str> = settings["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|provider| provider["available"] == true)
        .map(|provider| provider["id"].as_str().unwrap())
        .collect();
    assert_eq!(usable, ["elevenlabs", "openrouter"]);
    let models = settings["models"].as_array().unwrap();
    for id in [
        "openrouter:microsoft/mai-transcribe-2.5",
        "openrouter:elevenlabs/scribe-v3",
        "openrouter:mistralai/voxtral-mini-transcribe-3-1",
    ] {
        let model = models.iter().find(|model| model["id"] == id).unwrap();
        assert_eq!(
            (
                &model["provider"],
                &model["available"],
                &model["credential"],
                &model["accepts_language_set"],
                &model["biasing"],
            ),
            (
                &json!("openrouter"),
                &json!(true),
                &json!("OPENROUTER_API_KEY"),
                &json!(true),
                &json!("keyterms"),
            ),
            "{id}"
        );
    }

    // Without its key OpenRouter is not there, and nothing is sent to it.
    std::fs::write(&keys, "[elevenlabs]\napi_key = \"eleven-key-in-file\"\n").unwrap();
    let (status, said) = hear(
        &[(
            "X-Transcription-Model",
            "openrouter:microsoft/mai-transcribe-2.5",
        )],
        b"clip",
    );
    assert_ne!(status, 200, "{said}");
    assert_eq!(routed.lock().unwrap().len(), 3);
}

#[test]
fn dictation_and_call_try_a_ready_local_worker_only_if_it_knows_the_languages() {
    use super::{WHISPER_STAND_IN, pair, speech_reply_stand_in};
    const TWO: &str = "elevenlabs:scribe_v3,openrouter:microsoft/mai-transcribe-2.5";
    for model in ["small", "small.en"] {
        let (scribe, first) = speech_reply_stand_in("502 Bad Gateway", "{}");
        let (router, second) = speech_reply_stand_in("402 Payment Required", "{}");
        let place = Place::new("local-last");
        let worker = place.root.join("worker.sh");
        std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
        let host = place.start_in(
            "admin",
            &[
                "--whisper-python",
                "sh",
                "--whisper-worker",
                worker.to_str().unwrap(),
                "--whisper-model",
                model,
            ],
            &[
                ("HOME", place.root.to_str().unwrap()),
                ("CLARP_SCRIBE_ENDPOINT", &scribe),
                ("CLARP_OPENROUTER_STT_ENDPOINT", &router),
                ("ELEVEN_API_KEY", "test-key"),
                ("OPENROUTER_API_KEY", "test-key"),
            ],
        );
        super::wait_for("worker ready", || {
            fetch(
                &host,
                "admin",
                "POST",
                "/transcribe",
                &[("X-Transcription-Model", "local")],
                b"warm",
            )
            .status
                == 200
        });
        let session = host.new_agent("Listener");
        host.post("/transcription-providers", json!({"agent_engines":{(&session):TWO},"agent_languages":{(&session):"no,en"},"call_engines":TWO}));
        let (phone, _) = pair(&host, "Phone", "full");
        let (_, opened) = host.ask_as(&phone, "POST", "/calls", Some(&json!({"agents":[session]})));
        let call = opened["call"]["call_id"].as_str().unwrap();
        for in_call in [false, true] {
            let mut headers = vec![("X-Transcription-Session", session.as_str())];
            if in_call {
                headers.push(("X-Clarp-Call-Id", call));
            }
            let result = fetch(&host, &phone, "POST", "/transcribe", &headers, b"abc");
            let body: Value = serde_json::from_slice(&result.body).unwrap();
            if model == "small" {
                assert_eq!(result.status, 200, "{body}");
                assert_eq!(body["text"], "Open the log of 3 bytes.");
                assert_eq!(body["stt"]["local_fallback"], true);
                assert_eq!(body["stt"]["effective_engine"], "faster-whisper:small");
            } else {
                // Only chat reached the temporarily unavailable first engine.
                assert_eq!(result.status, if in_call { 402 } else { 500 }, "{body}");
                if !in_call {
                    assert_eq!(body["error_code"], "provider_unavailable");
                }
                let trace = result.header("x-retained-clip-trace");
                assert!(
                    place
                        .root
                        .join("data/heard")
                        .join(format!("{trace}.clip"))
                        .is_file()
                );
            }
        }
        // The call's configured language policy skips Scribe for a set.
        assert_eq!(first.lock().unwrap().len(), 1);
        assert_eq!(second.lock().unwrap().len(), 2);
    }
}

#[test]
fn only_a_chosen_english_setting_allows_an_english_only_backup() {
    use super::{WHISPER_STAND_IN, speech_reply_stand_in};
    let place = Place::new("implicit-language");
    let worker = place.root.join("worker.sh");
    std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
    let (router, _) = speech_reply_stand_in("402 Payment Required", "{}");
    let host = place.start_in(
        "admin",
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            worker.to_str().unwrap(),
            "--whisper-model",
            "small.en",
        ],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_OPENROUTER_STT_ENDPOINT", &router),
            ("OPENROUTER_API_KEY", "test"),
        ],
    );
    super::wait_for("worker ready", || {
        fetch(
            &host,
            "admin",
            "POST",
            "/transcribe",
            &[("X-Transcription-Model", "local")],
            b"warm",
        )
        .status
            == 200
    });
    let session = host.new_agent("Listener");
    let upload = || {
        fetch(
            &host,
            "admin",
            "POST",
            "/transcribe",
            &[("X-Transcription-Session", &session), ("X-Hands-Free", "1")],
            b"abc",
        )
    };
    host.post(
        "/transcription-settings",
        json!({"engines":"openrouter:microsoft/mai-transcribe-2.5"}),
    );
    assert_eq!(upload().status, 402);
    host.post("/transcription-settings", json!({"language":"en"}));
    for _ in 0..2 {
        let res = upload();
        assert_eq!(res.status, 200, "{}", res.text());
    }
    let log = host.get(&format!("/log?session={session}&limit=100"));
    let turns = log["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 1, "{log}");
    assert_eq!(turns[0]["origin"], "system");
    assert_eq!(
        turns[0]["text"],
        "OpenRouter is out of credits. A model on your computer wrote this down, so it may be less exact."
    );
    let saved = host.post(
        "/transcription-settings",
        json!({"engines":"faster-whisper:small.en,local,openrouter:microsoft/mai-transcribe-2.5"}),
    );
    assert_eq!(
        saved["engines"],
        "local,openrouter:microsoft/mai-transcribe-2.5"
    );
    let failed = fetch(
        &host,
        "admin",
        "POST",
        "/transcribe",
        &[("X-Transcription-Session", &session)],
        b"xx",
    );
    assert_eq!(failed.status, 402);
}

#[test]
fn a_later_payment_refusal_preserves_retry_and_a_call_warms_a_backup_without_waiting() {
    use super::{WHISPER_STAND_IN, pair, speech_reply_stand_in};
    let place = Place::new("transient-before-credit");
    let worker = place.root.join("worker.sh");
    let marker = place.root.join("started");
    let allow = place.root.join("allow-load");
    let expired = place.root.join("expired");
    // The simulated engine waits until the first call request has returned.
    // No elapsed-time assertion. A safety exit keeps a regression from hanging.
    std::fs::write(&worker,format!(
        "touch '{}'\nn=0\nwhile [ ! -e '{}' ]; do n=$((n+1)); if [ $n -gt 150 ]; then touch '{}'; exit 1; fi; sleep 0.05; done\n{WHISPER_STAND_IN}",
        marker.display(),allow.display(),expired.display()
    )).unwrap();
    let (scribe, first) = speech_reply_stand_in("502 Bad Gateway", "{}");
    let (router, second) = speech_reply_stand_in("402 Payment Required", "{}");
    let host = place.start_in(
        "admin",
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            worker.to_str().unwrap(),
            "--whisper-model",
            "small",
        ],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
            ("CLARP_OPENROUTER_STT_ENDPOINT", &router),
            ("ELEVEN_API_KEY", "test-key"),
            ("OPENROUTER_API_KEY", "test-key"),
        ],
    );
    let session = host.new_agent("Listener");
    let order = "elevenlabs:scribe_v3,openrouter:microsoft/mai-transcribe-2.5";
    host.post(
        "/transcription-providers",
        json!({"engines":format!("{order},local"),"language":"en"}),
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let (_, opened) = host.ask_as(&phone, "POST", "/calls", Some(&json!({"agents":[session]})));
    let id = opened["call"]["call_id"].as_str().unwrap();
    let headers = [
        ("X-Transcription-Session", session.as_str()),
        ("X-Clarp-Call-Id", id),
    ];
    let result = fetch(&host, &phone, "POST", "/transcribe", &headers, b"synthetic");
    let body: Value = serde_json::from_slice(&result.body).unwrap();
    assert_eq!(result.status, 500, "{body}");
    assert_eq!(body["error_code"], "provider_unavailable");
    assert_eq!(body["stt"]["attempts"][2]["reason"], "local_not_ready");
    super::wait_for("the local worker to start", || marker.exists());
    assert!(!expired.exists());
    assert_eq!(first.lock().unwrap().len(), 1);
    assert_eq!(second.lock().unwrap().len(), 1);

    std::fs::write(&allow, b"ready").unwrap();
    super::wait_for("the worker to finish loading", || {
        host.get("/diagnostics/health")["checks"]["stt_ready"] == true
    });
    let next = fetch(&host, &phone, "POST", "/transcribe", &headers, b"abc");
    let reply: Value = serde_json::from_slice(&next.body).unwrap();
    assert_eq!(next.status, 200, "{reply}");
    assert_eq!(reply["text"], "Open the log of 3 bytes.");
    assert_eq!(reply["stt"]["local_fallback"], true);
    assert_eq!(reply["stt"]["backup_for"], "elevenlabs:scribe_v3");
}

#[test]
fn the_first_call_clip_loads_the_only_allowed_engine_when_cloud_speech_is_off() {
    use super::{WHISPER_STAND_IN, pair};
    let place = Place::new("call-local-only");
    let worker = place.root.join("worker.sh");
    std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
    let (scribe, requests) = scribe_stand_in(r#"{"text":"Unexpected.","words":[]}"#);
    let host = place.start_in(
        "admin",
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            worker.to_str().unwrap(),
            "--whisper-model",
            "small",
        ],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
            ("ELEVEN_API_KEY", "test-key"),
        ],
    );
    let agent = host.post(
        "/agents",
        json!({"name":"Quiet","backend":"scripted","cloud_speech":false}),
    );
    let session = agent["session"].as_str().unwrap();
    host.post(
        "/transcription-providers",
        json!({"engines":"elevenlabs:scribe_v3,local"}),
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let (_, started) = host.ask_as(&phone, "POST", "/calls", Some(&json!({"agents":[session]})));
    let id = started["call"]["call_id"].as_str().unwrap();
    assert_eq!(
        host.get("/diagnostics/health")["checks"]["stt_ready"],
        false
    );
    let reply = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("X-Transcription-Session", session),
            ("X-Clarp-Call-Id", id),
        ],
        b"abc",
    );
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(reply.status, 200, "{body}");
    assert_eq!(body["text"], "Open the log of 3 bytes.");
    assert_eq!(body["stt"]["attempts"][0]["reason"], "cloud_speech_off");
    assert_eq!(body["stt"]["effective_engine"], "faster-whisper:small");
    // Two bytes make the local worker refuse. A cloud entry after
    // the local one cannot mask its retryable error as a policy refusal.
    host.post(
        "/transcription-providers",
        json!({"engines":"local,elevenlabs:scribe_v3"}),
    );
    let failed = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("X-Transcription-Session", session),
            ("X-Clarp-Call-Id", id),
        ],
        b"ab",
    );
    assert_eq!(failed.status, 500, "{}", failed.text());
    let body: Value = serde_json::from_slice(&failed.body).unwrap();
    assert_eq!(body["stt"]["attempts"][1]["reason"], "cloud_speech_off");
    assert!(requests.lock().unwrap().is_empty());
}
