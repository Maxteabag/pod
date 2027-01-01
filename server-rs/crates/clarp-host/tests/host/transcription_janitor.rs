//! A janitor has a recording transcribed by the engine the owner chose, and nobody takes the
//! words for the user's own.

use super::*;

#[test]
fn a_janitors_recording_is_heard_in_its_languages_and_kept_nowhere() {
    let place = Place::new("transcription-janitor");
    let (scribe, heard) = scribe_stand_in(r#"{"text":"Hei, this is a note.","words":[]}"#);
    let host = place.start_in(
        "",
        &["--accounts", "none"],
        &[
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
            ("ELEVEN_API_KEY", "stand-in-scribe"),
        ],
    );
    let chat = host.new_agent("Bystander");
    let sweeper = host.new_agent("Sweeper");
    host.post("/janitors", json!({ "session": sweeper }));
    host.post(
        "/transcription-providers",
        json!({
            "engine": "elevenlabs:scribe_v3",
            "language": "en",
            "retain_audio": true,
            "agent_languages": { (chat.as_str()): "de" },
        }),
    );
    host.post("/select", json!({ "session": chat }));
    let (code, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "transcription",
            "agent",
            "--session",
            &sweeper,
            "--language",
            "no,en",
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let transcribe = |session: &str| -> Value {
        let named = [
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Session", session),
            ("X-Transcription-ID", session),
        ];
        let reply = fetch(&host, "", "POST", "/transcribe", &named, b"a piece");
        assert_eq!(reply.status, 200);
        serde_json::from_slice(&reply.body).unwrap()
    };
    let timeline = || host.get("/voice-events").to_string();
    let clips = || {
        std::fs::read_dir(place.root.join("data/heard"))
            .map(|all| all.flatten().count())
            .unwrap_or(0)
    };

    let said = transcribe(&sweeper);
    assert_eq!(said["text"], "Hei, this is a note.");
    assert_eq!(said["herald_consumed"], false);
    assert!(said["vocab_run_id"].is_null(), "{said}");
    assert_eq!(clips(), 0);
    // Sent again it has the same answer, and neither is an utterance on the voice timeline.
    assert_eq!(transcribe(&sweeper)["cached"], true);
    // A set of languages is left to the engine to tell apart: the open chat's German is not sent.
    assert!(!heard.lock().unwrap()[0].contains("name=\"language_code\""));

    // The same clip for the chat is the user's: in German, and a run the vocabulary learns from.
    let said = transcribe(&chat);
    assert!(said["vocab_run_id"].as_i64().is_some(), "{said}");
    assert!(heard.lock().unwrap()[1].contains("name=\"language_code\""));
    assert_eq!(clips(), 1);
    wait_for("the chat's clip on the timeline", || {
        timeline().contains(&chat)
    });
    assert!(!timeline().contains("\"retry\""), "{}", timeline());
    assert!(!timeline().contains(&sweeper), "{}", timeline());
}
