//! `clarp-admin transcription agent` (issue 764): one file a piece, declared in `host.rs`.

use super::*;

#[test]
fn an_agent_shows_and_sets_how_an_agent_is_heard_and_default_takes_it_away() {
    let place = Place::new("transcription-agent");
    let host = place.start();
    let session = host.new_agent("Listener");
    let other = host.new_agent("Bystander");
    let id = row_id(&host, &session);
    let admin = |args: &[&str]| {
        let mut all = vec!["clarp-admin", "transcription", "agent"];
        all.extend_from_slice(args);
        tool(&host, &place.root, None, &all)
    };
    let shown = |args: &[&str]| -> Value {
        let (code, out, err) = admin(args);
        assert_eq!(code, 0, "{args:?}: {err}");
        serde_json::from_str(&out).unwrap()
    };
    let kept = |key: &str| host.get("/transcription-providers")[key].clone();

    let before = shown(&["--session", &session]);
    assert_eq!(before["session"], json!(session));
    assert_eq!(before["agent_id"], json!(id));
    assert_eq!(before["own_language"], false);
    assert_eq!(before["language"], before["host_language"]);
    assert_eq!(before["engines"], json!([]));
    assert_eq!(before["own_engines"], false);

    let set = shown(&[
        "--session",
        &session,
        "--language",
        "no,en",
        "--engines",
        "elevenlabs:scribe_v2,google:chirp_3",
    ]);
    assert_eq!(set["language"], "no,en");
    assert_eq!(set["own_language"], true);
    assert_eq!(
        set["engines"],
        json!(["elevenlabs:scribe_v2", "google:chirp_3"])
    );
    assert_eq!(set["applies"], "next clip");
    // Kept under the session, and under the agent's id beside it, as an app's save keeps it.
    let languages = kept("agent_languages");
    assert_eq!(languages[session.to_lowercase().as_str()], "no,en");
    assert_eq!(languages[id.to_lowercase().as_str()], "no,en");
    assert_eq!(
        kept("agent_engines")[session.to_lowercase().as_str()],
        "elevenlabs:scribe_v2,google:chirp_3"
    );
    // The other agent is heard as before.
    assert_eq!(shown(&["--session", &other])["own_language"], false);

    // What an app's save refuses, the command refuses in the same words, and keeps nothing.
    let (code, _, err) = admin(&["--session", &session, "--language", "norsk"]);
    assert_eq!(code, 1);
    assert!(err.contains("ISO 639-1"), "{err}");
    let (code, _, err) = admin(&["--session", &session, "--engines", "nobody:none"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown transcription engine"), "{err}");
    assert_eq!(kept("agent_languages"), languages);
    let (code, _, err) = admin(&["--session", "no-such-agent"]);
    assert_eq!(code, 1);
    assert!(err.contains("no such agent session"), "{err}");
    let (code, _, err) = admin(&["--session", &session, "--loud"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("usage: pod-admin transcription agent"),
        "{err}"
    );

    // An app may have kept it under the agent's persona: default takes that away too.
    host.post(
        "/transcription-providers",
        json!({"agent_languages": {"listener": "de"}}),
    );
    let cleared = shown(&[
        "--session",
        &session,
        "--language",
        "default",
        "--engines",
        "default",
    ]);
    assert_eq!(cleared["own_language"], false, "{cleared}");
    assert_eq!(cleared["language"], cleared["host_language"]);
    assert_eq!(cleared["own_engines"], false);
    assert_eq!(kept("agent_languages"), json!({}));
    assert_eq!(kept("agent_engines"), json!({}));

    // Help is read without running the command.
    let (code, out, _) = admin(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("[--language LANGUAGE]"), "{out}");
}

#[test]
fn ordered_host_engines_survive_legacy_saves_and_report_the_last_refusal() {
    const FIRST: &str = "openrouter:microsoft/mai-transcribe-2.5";
    const SECOND: &str = "elevenlabs:scribe_v3";
    let place = Place::new("speech-defaults");
    let (router, seen) =
        speech_reply_stand_in("402 Payment Required", r#"{"error":"do not echo this"}"#);
    let (scribe, sent) = scribe_stand_in(r#"{"text":"A second hearing.","words":[]}"#);
    let keys = place.root.join("owner.toml");
    std::fs::write(&keys, "").unwrap();
    let host = place.start_in(
        "admin",
        &["--speech-keys", keys.to_str().unwrap()],
        &[
            ("OPENROUTER_API_KEY", "test-router"),
            ("CLARP_OPENROUTER_STT_ENDPOINT", &router),
            ("ELEVEN_API_KEY", "test-scribe"),
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
        ],
    );
    let listener = host.new_agent("Listener");
    let order = format!("{FIRST},{SECOND}");
    let (code, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "transcription",
            "settings",
            "--engines",
            &order,
        ],
    );
    assert_eq!(code, 0, "{err}");
    let summary: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(summary["engines"], order);
    let settings = host.post("/transcription-providers", json!({"engine":FIRST}));
    assert_eq!(settings["engine"], FIRST);
    assert_eq!(settings["engines"], order);
    let (phone, _) = pair(&host, "Phone", "full");
    let (_, opened) = host.ask_as(
        &phone,
        "POST",
        "/calls",
        Some(&json!({"agents":[listener]})),
    );
    let call = opened["call"]["call_id"].as_str().unwrap();
    for in_call in [false, true] {
        let mut headers = vec![("X-Transcription-Session", listener.as_str())];
        if in_call {
            headers.push(("X-Clarp-Call-Id", call));
        }
        let result = fetch(&host, &phone, "POST", "/transcribe", &headers, b"example");
        let body: Value = serde_json::from_slice(&result.body).unwrap();
        assert_eq!(body["text"], "A second hearing.", "{body}");
    }
    let status = host.get("/transcription-providers");
    let row = status["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == FIRST)
        .unwrap();
    assert_eq!(row["last_problem"], "provider_quota_exceeded");
    assert_eq!(row["problem_url"], "https://openrouter.ai/settings/credits");
    let command = |args: &[&str]| {
        let mut cmd = vec!["clarp-admin", "transcription", "settings"];
        cmd.extend_from_slice(args);
        let (code, out, err) = tool(&host, &place.root, None, &cmd);
        assert_eq!(code, 0, "{err}");
        serde_json::from_str::<Value>(&out).unwrap()
    };
    assert_eq!(
        command(&["--problem", FIRST])["last_problem"],
        "provider_quota_exceeded"
    );
    std::fs::write(&keys, "[openrouter]\napi_key='different-test-key'\n").unwrap();
    assert!(command(&["--problem", FIRST])["last_problem"].is_null());
    let third = "google:gemini-transcribe-1";
    assert_eq!(
        command(&["--add", third])["engines"],
        format!("{order},{third}")
    );
    assert_eq!(
        command(&["--move", third, "--to", "1"])["engines"],
        format!("{third},{order}")
    );
    let stale = host.ask_as(
        "admin",
        "POST",
        "/transcription-settings",
        Some(&json!({"engines":SECOND,"expected_engines":order})),
    );
    assert_eq!(stale.0, 409);
    assert_eq!(command(&["--remove", third])["engines"], order);
    assert!(!status.to_string().contains("do not echo"));
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(sent.lock().unwrap().len(), 2);
    let settings = host.post("/transcription-settings", json!({"engine":SECOND}));
    assert_eq!(settings["engines"], SECOND);
    let (status, _) = host.ask_as(
        "admin",
        "POST",
        "/transcription-settings",
        Some(&json!({"engines":format!("{FIRST},not-an-engine")})),
    );
    assert_eq!(status, 400);
    assert_eq!(host.get("/transcription-providers")["engines"], SECOND);
}

#[test]
fn an_outage_stays_one_where_the_next_engine_cannot_take_the_languages() {
    const ORDER: &str = "elevenlabs:scribe_v3,deepgram:nova-3";
    let place = Place::new("speech-defaults-languages");
    let (scribe, asked) = speech_reply_stand_in("502 Bad Gateway", "{}");
    let host = place.start_in(
        "admin",
        &[],
        &[
            ("ELEVEN_API_KEY", "test-scribe"),
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
            ("DEEPGRAM_API_KEY", "test-nova"),
        ],
    );
    let listener = host.new_agent("Listener");
    let settings = host.post(
        "/transcription-providers",
        json!({"engines":ORDER,"agent_languages":{(&listener):"no,en"}}),
    );
    assert_eq!(settings["engines"], ORDER);
    let headers = [("X-Transcription-Session", listener.as_str())];
    let result = fetch(&host, "admin", "POST", "/transcribe", &headers, b"example");
    let said = String::from_utf8_lossy(&result.body);
    // The phone sends this clip again by itself. After a refusal (422) it would not.
    assert_eq!(result.status, 500, "{said}");
    assert_eq!(asked.lock().unwrap().len(), 1);
}
