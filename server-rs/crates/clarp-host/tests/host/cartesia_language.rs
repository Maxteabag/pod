//! R168 at the speech, fallback and cache boundaries with loopback speakers.

use super::*;

#[test]
fn every_agent_cartesia_request_uses_its_first_supported_language() {
    let place = Place::new("cartesia-language");
    let cartesia = cartesia_stand_in(vec![19; 2000]);
    let (eleven, failures) = answers(vec![("/", "503 No Audio", String::new())]);
    let owners = place.root.join("synthetic-voice.toml");
    let configure = |model: &str, primary: &str, fallback: &str| {
        std::fs::write(&owners, format!(
            "[tts]\nprovider='{primary}'\nfallback='{fallback}'\n[cartesia]\napi_key='fixture'\nmodel='{model}'\n[elevenlabs]\napi_key='fixture'\n[cartesia.voices]\nRachel='fixture-narrator'\n"
        )).unwrap();
    };
    let home = place.root.to_str().unwrap();
    let start = || {
        place.start_in(
            "",
            &[
                "--accounts",
                "none",
                "--speech-keys",
                owners.to_str().unwrap(),
            ],
            &[
                ("HOME", home),
                ("XDG_CONFIG_HOME", home),
                ("XDG_DATA_HOME", home),
                ("XDG_CACHE_HOME", home),
                ("XDG_STATE_HOME", home),
                ("CLARP_CARTESIA_ENDPOINT", &cartesia.address),
                ("CLARP_ELEVEN_VOICE_ENDPOINT", &eleven),
                ("GOOGLE_APPLICATION_CREDENTIALS", ""),
                ("GEMINI_API_KEY", ""),
                ("DEEPGRAM_API_KEY", ""),
                ("GOOGLE_VERTEX_API_KEY", ""),
            ],
        )
    };

    configure("sonic-3", "cartesia", "none");
    let host = start();
    let voice = json!({"cartesia":"fixture-voice", "elevenlabs":"fixture-eleven"}).to_string();
    let made = host.post(
        "/agents",
        json!({"name":"Language Tester","backend":"scripted","voice_id":voice}),
    );
    let session = made["session"].as_str().unwrap();
    let set = |host: &Host, default, own: Value| {
        host.post(
            "/transcription-providers",
            json!({"language": default, "agent_languages":{"Language Tester": own}}),
        );
    };
    let requested = |text: &str| {
        cartesia.asked().into_iter().find(|row| {
            row["transcript"]
                .as_str()
                .is_some_and(|spoken| spoken.contains(text))
        })
    };
    let speak = |host: &Host, text: &str, language: &str| {
        host.send_aloud(
            session,
            &format!("<speak>{text}</speak>"),
            &text.replace(' ', "-"),
        );
        wait_for(text, || requested(text).is_some());
        let sent = requested(text).unwrap();
        assert_eq!(sent["language"], language, "{sent}");
        assert_eq!(sent["voice"]["id"], "fixture-voice", "{sent}");
    };

    set(&host, "fr", json!("nb,de"));
    speak(&host, "first mapped reply", "no");
    set(&host, "fr", json!("nn,ja"));
    speak(&host, "second mapped reply", "no");
    set(&host, "fr", Value::Null);
    speak(&host, "host default reply", "fr");

    // An agent heard in Norwegian first, then English, answers in both: each part is sent as
    // the language it says it is in, and one that says none as the first it is heard in.
    set(&host, "fr", json!("no,en"));
    host.send_aloud(
        session,
        "<speak lang=\"en\">bilingual english part</speak> Written. \
         <speak lang=\"nb\">tospraaklig norsk del</speak> \
         <speak lang=\"en-GB\">bilingual british part</speak> \
         <speak>bilingual unmarked part</speak> \
         <speak lang=\"English\">bilingual misnamed part</speak>",
        "bilingual-reply",
    );
    for (text, language) in [
        ("bilingual english part", "en"),
        ("tospraaklig norsk del", "no"),
        ("bilingual british part", "en"),
        ("bilingual unmarked part", "no"),
        ("bilingual misnamed part", "no"),
    ] {
        wait_for(text, || requested(text).is_some());
        let sent = requested(text).unwrap();
        assert_eq!(sent["language"], language, "{sent}");
        let transcript = sent["transcript"].as_str().unwrap();
        assert!(!transcript.contains('<'), "{sent}");
    }

    set(&host, "fr", json!("nb,de"));
    configure("sonic-2", "cartesia", "none");
    speak(&host, "narrow model reply", "en");
    let warning = "cartesiaLanguageUnsupported no on sonic-2 -> en";
    wait_for("one fallback log", || {
        host.heard.lock().unwrap().contains(warning)
    });
    assert_eq!(host.heard.lock().unwrap().matches(warning).count(), 1);

    configure("sonic-3", "elevenlabs", "cartesia");
    speak(&host, "eleven fallback reply", "no");
    assert_eq!(failures.lock().unwrap().len(), 1);
    assert!(
        failures.lock().unwrap()[0]
            .starts_with("GET /v1/text-to-speech/fixture-eleven/stream-input")
    );

    // Agent-scoped free-text preview is another direct caller of the Cartesia adapter.
    configure("sonic-latest", "cartesia", "none");
    set(&host, "fr", json!("or,en"));
    host.post("/preview", json!({"session":session,"voice_id":r#"{"cartesia":"fixture-voice"}"#,"text":"free preview language"}));
    assert_eq!(
        requested("free preview language").unwrap()["language"],
        "or"
    );

    // The narration bytes are a language-sensitive cache, including on a settings change.
    let narration = || {
        fetch(
            &host,
            "",
            "GET",
            "/controller-narration?text=Language%20cache",
            &[],
            &[],
        )
    };
    let initial = cartesia.asked().len();
    assert_eq!(narration().status, 200);
    assert_eq!(cartesia.asked().last().unwrap()["language"], "fr");
    assert_eq!(narration().status, 200);
    assert_eq!(cartesia.asked().len(), initial + 1);
    set(&host, "no", json!("or,en"));
    assert_eq!(narration().status, 200);
    assert_eq!(cartesia.asked().last().unwrap()["language"], "no");
    assert_eq!(cartesia.asked().len(), initial + 2);

    host.kill();
    {
        use clarp_ports::kv::KeyValueEngine as _;
        let mut store = clarp_store_sqlite::SqliteKeyValue
            .open(&place.root.join("data/fleet.db"))
            .unwrap();
        store
            .put("setting", "transcription.agent_languages", b"{")
            .unwrap();
        store
            .put("setting", "transcription.language", b"invalid")
            .unwrap();
    }
    let host = start();
    speak(&host, "unreadable setting reply", "en");
}
