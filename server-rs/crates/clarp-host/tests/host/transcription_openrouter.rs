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
fn dictation_and_call_continue_past_a_payment_refusal_only_with_a_next_engine() {
    use super::{WHISPER_STAND_IN, pair, speech_reply_stand_in};
    use clarp_ports::kv::KeyValueEngine as _;

    const TWO: &str = "elevenlabs:scribe_v3,openrouter:microsoft/mai-transcribe-2.5";
    let (scribe, first) = speech_reply_stand_in("502 Bad Gateway", "{}");
    let (router, second) =
        speech_reply_stand_in("402 Payment Required", r#"{"error":"credits depleted"}"#);
    let (nova, third) = scribe_stand_in(
        r#"{"results":{"channels":[{"alternatives":[{"transcript":"Third engine."}]}]}}"#,
    );
    for backup in ["", "deepgram:nova-3", "faster-whisper:small"] {
        let local = backup == "faster-whisper:small";
        let order = if backup.is_empty() {
            TWO.into()
        } else {
            format!("{TWO},{backup}")
        };
        let place = Place::new("speech-order");
        let worker = place.root.join("worker.sh");
        std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
        if local {
            // The settings endpoint accepts only cloud models in a list. Older lists
            // may already contain a local model. Exercise the reader for those too.
            std::fs::create_dir(place.root.join("data")).unwrap();
            let mut db = clarp_store_sqlite::SqliteKeyValue
                .open(&place.root.join("data/fleet.db"))
                .unwrap();
            db.put(
                "setting",
                clarp_kernel::languages::AGENT_ENGINES_KEY,
                json!({"listener":order,"caller":order})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap();
        }
        let home = place.root.to_str().unwrap();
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
                ("HOME", home),
                ("XDG_DATA_HOME", home),
                ("DEEPGRAM_API_KEY", "test-third"),
                ("CLARP_NOVA_ENDPOINT", &nova),
                ("CLARP_OPENROUTER_STT_ENDPOINT", &router),
                ("CLARP_SCRIBE_ENDPOINT", &scribe),
                ("OPENROUTER_API_KEY", "test-router"),
                ("ELEVEN_API_KEY", "test-scribe"),
            ],
        );
        super::wait_for("the local worker to be ready", || {
            let warm = fetch(
                &host,
                "admin",
                "POST",
                "/transcribe",
                &[("X-Transcription-Model", "faster-whisper:small")],
                b"warm",
            );
            if warm.status == 503 {
                return false;
            }
            assert_eq!(warm.status, 200, "{}", warm.text());
            true
        });
        let listener = host.new_agent("Listener");
        let caller = host.new_agent("Caller");
        let mut settings = json!({});
        if backup.is_empty() {
            settings["agent_languages"] = json!({(&listener): "no,en"});
        }
        if !local {
            settings["agent_engines"] = json!({(&listener):order});
            settings["call_engines"] = json!(order);
            host.post("/transcription-providers", settings);
        }
        let (phone, _) = pair(&host, "Phone", "full");
        let (status, opened) = host.ask_as(
            &phone,
            "POST",
            "/calls",
            Some(&json!({"agents":[caller,listener]})),
        );
        assert_eq!(status, 200, "{opened}");
        let call = opened["call"]["call_id"].as_str().unwrap();
        for (session, in_call) in [(&listener, false), (&caller, true), (&listener, true)] {
            let mut headers = vec![("X-Transcription-Session", session.as_str())];
            if in_call {
                headers.push(("X-Clarp-Call-Id", call));
            }
            let before = [
                first.lock().unwrap().len(),
                second.lock().unwrap().len(),
                third.lock().unwrap().len(),
            ];
            let result = fetch(&host, &phone, "POST", "/transcribe", &headers, b"abc");
            let body: Value = serde_json::from_slice(&result.body).unwrap();
            let skipped = in_call && session == &listener && backup.is_empty();
            assert_eq!(
                first.lock().unwrap().len(),
                before[0] + usize::from(!skipped),
                "{body}"
            );
            assert_eq!(second.lock().unwrap().len(), before[1] + 1, "{body}");
            assert_eq!(
                third.lock().unwrap().len(),
                before[2] + usize::from(backup == "deepgram:nova-3"),
                "{body}"
            );
            if backup.is_empty() {
                assert_eq!(result.status, 402, "{body}");
                assert!(body["text"].is_null());
                assert_eq!(body["error_code"], "provider_quota_exceeded");
            } else {
                assert_eq!(result.status, 200, "{body}");
                assert_eq!(
                    body["text"],
                    if local {
                        "Open the log of 3 bytes."
                    } else {
                        "Third engine."
                    },
                    "{body}"
                );
                if in_call {
                    assert_eq!(body["stt"]["effective_engine"], backup);
                }
            }
        }
    }
}
