use super::*;
use clarp_kernel::{oracle::MUSE_MODEL, python::b64encode};

const PICKER: &str = "/oracle/voice-provider?provider_models=1";
const FIXTURE: &str = "muse-fixture-key-do-not-echo";

fn packet(kind: &str, sequence: u32, mut message: Value) -> Value {
    message["type"] = json!(kind);
    json!({"type":kind,"event_id":format!("fixture_{sequence}"),"message":message})
}

#[test]
fn oracle_muse_picker_persists_voice_and_projects_legacy_settings() {
    let place = Place::new("oracle-muse-picker");
    let env = [
        ("META_API_KEY", FIXTURE),
        ("OPENAI_API_KEY", "router-fixture"),
    ];
    {
        let host = place.start_in("admin", &[], &env);
        let info = host.get("/server-info");
        assert_eq!(info["contract"]["features"]["oracle_muse_voice"], 262);
        assert!(
            info["capabilities"]["features"]
                .as_array()
                .unwrap()
                .contains(&json!("oracle_muse_voice"))
        );
        assert_eq!(host.get(PICKER)["muse"]["voice"], "jade");
        assert!(
            host.get(PICKER)["muse"]["voices"]
                .as_array()
                .unwrap()
                .contains(&json!("rain"))
        );
        assert_eq!(
            host.ask(
                "PUT",
                PICKER,
                Some(&json!({
                    "provider":"muse","model":MUSE_MODEL,"voice":"rain"
                }))
            )
            .0,
            200
        );
        assert_eq!(
            host.ask(
                "PUT",
                PICKER,
                Some(&json!({"provider":"muse","voice":"unknown"}))
            )
            .0,
            400
        );
        assert_eq!(
            host.ask("POST", PICKER, Some(&json!({"provider":"muse"})))
                .0,
            200
        );
        let legacy = host.get("/oracle/voice-provider");
        assert_eq!(legacy["available"], json!(["muse"]));
        assert!(legacy.get("muse").is_none());
        assert!(!host.get(PICKER).to_string().contains(FIXTURE));
    }
    let host = place.start_in("admin", &[], &env);
    assert_eq!(host.get(PICKER)["selected"], "muse");
    assert_eq!(host.get(PICKER)["muse"]["voice"], "rain");
    assert_eq!(host.get("/oracle/status")["v2"]["model"], MUSE_MODEL);
}

#[test]
fn oracle_muse_key_is_write_only_and_preserves_the_existing_config() {
    use std::os::unix::fs::PermissionsExt;

    let place = Place::new("oracle-muse-key");
    let config = place.root.join("speech.toml");
    let original = "# Speech owner settings\n[openai]\napi_key = \"router-fixture\"\n";
    std::fs::write(&config, original).unwrap();
    let host = place.start_in("admin", &["--speech-keys", config.to_str().unwrap()], &[]);
    assert_eq!(host.get(PICKER)["muse_key_configurable"], true);
    let (status, reply) = host.ask("PUT", "/oracle/muse-key", Some(&json!({"api_key":FIXTURE})));
    assert_eq!(status, 200);
    assert_eq!(reply["muse"]["model"], MUSE_MODEL);
    assert!(!reply.to_string().contains(FIXTURE));
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.starts_with(original));
    assert!(saved.contains(FIXTURE));
    assert_eq!(
        std::fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn oracle_muse_loopback_forwards_pcm_transcribes_delegates_and_redacts() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("ws://{}/v1/voice/realtime", listener.local_addr().unwrap());
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..2 {
            let (stream, _) = listener.accept().unwrap();
            let answers: Answers = Arc::new(|request| {
                (request["model"] == MUSE_MODEL).then(|| {
                    packet(
                        "session.created",
                        1,
                        json!({
                            "session":{"audio":{"output":{"voice":"rain"}}}
                        }),
                    )
                })
            });
            send.send(End::of(tungstenite::accept(stream).unwrap(), answers))
                .unwrap();
        }
    });
    let place = Place::new("oracle-muse-loopback");
    let router = stand_in_oracle_router();
    router.wants(json!([{"type":"message","content":[
        {"type":"output_text","text":"The fixture status is green."}
    ]}]));
    let host = place.start_in(
        "admin",
        &[],
        &[
            ("CLARP_MUSE_REALTIME_ENDPOINT", &endpoint),
            ("CLARP_ROUTER_ENDPOINT", &router.address),
            ("META_API_KEY", FIXTURE),
            ("OPENAI_API_KEY", "router-fixture"),
        ],
    );
    assert_eq!(
        host.ask(
            "PUT",
            PICKER,
            Some(&json!({"provider":"muse","voice":"rain"}))
        )
        .0,
        200
    );
    let (key, _) = pair(&host, "Phone", "full");
    let phone = End::of_a_phone(
        socket_at(&host, &key, "/oracle/realtime?delegation_strategy=operator").unwrap(),
    );
    let muse = receive.recv_timeout(Duration::from_secs(10)).unwrap();
    let started = phone.told_of("session.started", 1);
    assert_eq!(started[0]["session"]["provider"], "muse");
    assert_eq!(started[0]["session"]["model"], MUSE_MODEL);
    assert_eq!(started[0]["session"]["voice"], "rain");
    let setup = &muse.told()[0];
    assert_eq!(
        setup["authorization"]["access_token"].as_str(),
        Some(FIXTURE)
    );
    assert_eq!(setup["session"]["audio"]["input"]["format"]["rate"], 24000);
    assert_eq!(setup["session"]["audio"]["output"]["format"]["rate"], 24000);
    assert_eq!(setup["session"]["delegation"]["type"], "CLIENT");
    let pcm = b64encode(&[0xE8, 0x03].repeat(960));
    phone.says(&json!({"type":"session.input_audio.append","audio":pcm}));
    assert_eq!(
        muse.told_of("input_audio_buffer.append", 1)[0]["message"]["audio"],
        pcm
    );
    let events = [
        packet(
            "input_audio_buffer.speech_started",
            2,
            json!({"item_id":"turn"}),
        ),
        packet(
            "conversation.item.input_audio_transcription.delta",
            10,
            json!({"item_id":"turn","delta":"Can my contact"}),
        ),
        packet("input_audio_buffer.committed", 3, json!({"item_id":"turn"})),
        packet(
            "conversation.delegation.created",
            4,
            json!({"delegation_id":"dlg"}),
        ),
        packet(
            "conversation.item.input_audio_transcription.completed",
            5,
            json!({"item_id":"turn","transcript":"Can my contact check the status?"}),
        ),
        packet("response.created", 6, json!({"response":{"id":"reply"}})),
        packet(
            "response.output_audio.delta",
            7,
            json!({"response_id":"reply","delta":pcm}),
        ),
        packet(
            "response.output_audio_transcript.delta",
            8,
            json!({"response_id":"reply","delta":"I’ll ask."}),
        ),
        packet(
            "error",
            9,
            json!({"error":{"type":"invalid_request_error","message":format!("Rejected {FIXTURE}")}}),
        ),
    ];
    for event in events {
        muse.says(&event);
    }
    assert_eq!(
        phone.told_of("session.input_transcript.delta", 1)[0]["delta"],
        "Can my contact check the status?"
    );
    assert_eq!(
        phone.told_of("session.output_audio.delta", 1)[0]["delta"],
        pcm
    );
    assert_eq!(
        phone.told_of("session.output_transcript.delta", 1)[0]["delta"],
        "I’ll ask."
    );
    assert_eq!(
        phone.told_of("oracle_v2.input_transcript.partial", 1)[0]["delta"],
        "Can my contact"
    );
    let errors = phone.told_of("error", 1);
    assert_eq!(errors[0]["error"]["message"], "muse: Rejected [redacted]");
    assert!(
        !phone
            .told()
            .iter()
            .any(|event| event.to_string().contains(FIXTURE))
    );
    let (_, routed) = router.question(0);
    assert!(
        routed
            .to_string()
            .contains("Can my contact check the status?")
    );
    let items = muse.told_of("conversation.item.create", 1);
    let item = &items[0]["message"]["item"];
    assert_eq!(item["role"], "delegation_output");
    assert_eq!(item["delegation_id"], "dlg");
    assert!(
        item["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("green")
    );
    muse.told_of("response.create", 1);

    muse.leaves();
    let next = receive.recv_timeout(Duration::from_secs(10)).unwrap();
    phone.told_of("session.started", 2);
    assert!(
        next.told()[0]["session"]["preseeded_history"]
            .to_string()
            .contains("check the status")
    );
    assert_eq!(next.of_kind("input_audio_buffer.append").len(), 0);
    assert_eq!(next.of_kind("conversation.item.create").len(), 0);
    phone.says(&json!({"type":"session.close"}));
    let usage = phone.told_of("oracle_v2.usage", 1);
    assert_eq!(usage[0]["billing"], "muse_api");
    assert_eq!(usage[0]["reconnects"], 1);
}
