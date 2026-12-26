//! `WS /transcribe/live` with ElevenLabs Scribe v3 Live: the engine the owner picks in
//! `POST /transcription-settings`, the chat's words in the address of Scribe's socket (and no
//! other chat's), audio sent before `ready`, and the fall to Scribe when Gemini Live is closed
//! for quota during setup. Scribe, Gemini and Claude Code are stand-ins.

use super::*;

/// A stand-in Claude Code that answers nothing: the chat is read for its words, never curated.
const CLAUDE: &str = "#!/bin/sh\nexit 0\n";
const SCRIBE: &str = "elevenlabs:scribe_v3_live";
const GEMINI: &str = "google:gemini-transcribe-live-1";

/// One stream a stand-in Scribe took: the address it was opened at, its key, and its end.
struct Taken {
    uri: String,
    key: String,
    end: End,
}

/// A stand-in Scribe for `legs` streams: it opens each with `session_started`, shows a partial
/// for audio and commits what it heard for the client's `commit: true`.
#[allow(clippy::result_large_err)]
fn stand_in_scribe(legs: usize) -> (String, std::sync::mpsc::Receiver<Taken>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!(
        "ws://{}/v1/speech-to-text/realtime",
        listener.local_addr().unwrap()
    );
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..legs {
            let (stream, _) = listener.accept().unwrap();
            let asked = Arc::new(Mutex::new((String::new(), String::new())));
            let seen = asked.clone();
            let socket = tungstenite::accept_hdr(
                stream,
                move |request: &tungstenite::handshake::server::Request, response| {
                    let key = request.headers().get("xi-api-key");
                    let key = key.and_then(|k| k.to_str().ok()).unwrap_or("");
                    *seen.lock().unwrap() = (request.uri().to_string(), key.to_string());
                    Ok(response)
                },
            )
            .unwrap();
            let answers: Answers = Arc::new(|said| {
                if said["commit"] == true {
                    return Some(json!({"message_type": "committed_transcript",
                                       "text": "Ask Koko about Ringerikskraft."}));
                }
                Some(json!({"message_type": "partial_transcript", "text": "ask koko"}))
            });
            let end = End::of(socket, answers);
            end.says(&json!({"message_type": "session_started", "session_id": "s"}));
            let (uri, key) = asked.lock().unwrap().clone();
            send.send(Taken { uri, key, end }).unwrap();
        }
    });
    (address, recv)
}

/// A stand-in Gemini Live whose streams go as `hears` says, one by one: one that hears takes
/// the setup and ends the turn after `audioStreamEnd`; one that does not is closed with 1011
/// for quota once it has the setup, as Google closes it.
fn stand_in_gemini(hears: Vec<bool>) -> (String, std::sync::mpsc::Receiver<End>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}/bidi", listener.local_addr().unwrap());
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for hearing in hears {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            if !hearing {
                let _setup = socket.read();
                let quota = tungstenite::protocol::CloseFrame {
                    code: tungstenite::protocol::frame::coding::CloseCode::Error,
                    reason: "You exceeded your current quota".into(),
                };
                let _ = socket.close(Some(quota));
                let _ = socket.flush();
                continue;
            }
            let answers: Answers = Arc::new(|said| {
                if said.get("setup").is_some() {
                    return Some(json!({"setupComplete": {}}));
                }
                (said["realtimeInput"]["audioStreamEnd"] == true)
                    .then(|| json!({"serverContent": {"turnComplete": true}}))
            });
            send.send(End::of(socket, answers)).unwrap();
        }
    });
    (address, recv)
}

/// Streams `start` with a piece of audio sent before `ready`, and what the client was told at
/// the end: `ready` and `final`.
fn streamed(host: &Host, start: &Value) -> (Value, Value) {
    let phone = End::of_a_phone(socket_at(host, "", "/transcribe/live").unwrap());
    phone.says(start);
    phone.sends(&[1, 2, 3, 4]);
    let ready = phone.told_of("ready", 1)[0].clone();
    phone.says(&json!({"type": "end"}));
    let last = phone.told_of("final", 1)[0].clone();
    (ready, last)
}

fn keyterms(uri: &str) -> Vec<String> {
    let query = uri.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("keyterms="))
        .map(|term| term.replace('+', " "))
        .collect()
}

#[test]
fn scribe_live_is_chosen_in_the_settings_hears_the_named_chats_words_and_takes_over_from_gemini() {
    let place = Place::new("live-transcription-scribe");
    let claude = place.root.join("claude.sh");
    write_program(&claude, CLAUDE);
    let (scribe, scribe_streams) = stand_in_scribe(3);
    let (gemini, gemini_streams) = stand_in_gemini(vec![true, false]);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_ELEVENLABS_LIVE_STT_ENDPOINT", scribe.as_str()),
            ("CLARP_GEMINI_LIVE_ENDPOINT", gemini.as_str()),
            ("ELEVEN_API_KEY", "fixture-eleven"),
            ("GEMINI_API_KEY", "fixture-gemini"),
        ],
    );
    let features = host.get("/server-info")["capabilities"]["features"].clone();
    assert!(
        features
            .as_array()
            .unwrap()
            .contains(&json!("live_transcription_scribe_v3"))
    );
    // With both keys Gemini is the default and both engines are listed as usable.
    let caps = host.get("/transcription-capabilities");
    assert_eq!(caps["live_streaming_engine"], GEMINI, "{caps}");
    let engines = caps["live_streaming_engines"].as_array().unwrap().clone();
    let listed: Vec<_> = engines
        .iter()
        .map(|e| (e["id"].clone(), e["available"].clone()))
        .collect();
    assert_eq!(
        listed,
        vec![(json!(GEMINI), json!(true)), (json!(SCRIBE), json!(true))]
    );
    let (status, refused) = host.ask(
        "POST",
        "/transcription-settings",
        Some(&json!({"live_streaming_engine": "elevenlabs:scribe_v3"})),
    );
    assert_eq!(status, 400, "{refused}");
    let chosen = host.post(
        "/transcription-settings",
        json!({"live_streaming_engine": SCRIBE}),
    );
    assert_eq!(chosen["live_streaming_engine"], SCRIBE, "{chosen}");
    assert_eq!(chosen["live_streaming_engine_choice"], SCRIBE);

    let koko = host.new_agent("Koko");
    host.send(&koko, "ask about the Ringerikskraft demo", "m-1");
    wait_for("the message in the chat", || {
        host.get(&format!("/log?session={koko}"))
            .to_string()
            .contains("Ringerikskraft")
    });

    // The chat the stream names gives its words, in the address, with the key in the header.
    let named = json!({"type": "start", "sample_rate": 16000, "session": koko});
    let (ready, last) = streamed(&host, &named);
    assert_eq!(ready["engine"], SCRIBE);
    assert_eq!(last["engine"], SCRIBE);
    assert_eq!(last["text"], "Ask Koko about Ringerikskraft.");
    let taken = scribe_streams
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(taken.key, "fixture-eleven");
    assert!(
        taken
            .uri
            .starts_with("/v1/speech-to-text/realtime?model_id=scribe_v3_live")
    );
    assert!(
        taken
            .uri
            .contains("&audio_format=pcm_16000&commit_strategy=vad")
    );
    let words = keyterms(&taken.uri);
    assert!(words.contains(&"Ringerikskraft".to_string()), "{words:?}");
    assert!(words.contains(&"Koko".to_string()), "{words:?}");
    assert!(words.len() <= 100 && words.concat().chars().count() <= 1000);
    // The audio sent before `ready` reached Scribe, then the commit that ends it.
    let told = taken.end.told();
    assert_eq!(told[0]["message_type"], "input_audio_chunk");
    assert_eq!(told[0]["audio_base_64"], "AQIDBA==");
    assert_eq!(told.last().unwrap()["commit"], true);
    let runs = host.get(&format!("/vocab/runs?session={koko}&limit=1"))["runs"].clone();
    assert_eq!(runs[0]["model"], "scribe_v3_live", "{runs}");

    // A stream that names no chat is given no chat's words.
    let unnamed = json!({"type": "start", "sample_rate": 16000});
    let (ready, _) = streamed(&host, &unnamed);
    assert_eq!(ready["engine"], SCRIBE);
    let taken = scribe_streams
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    let words = keyterms(&taken.uri);
    assert!(!words.contains(&"Ringerikskraft".to_string()), "{words:?}");
    assert!(words.contains(&"Koko".to_string()), "{words:?}");

    // The owner switches back to Gemini, and Gemini hears the next stream.
    let chosen = host.post(
        "/transcription-settings",
        json!({"live_streaming_engine": GEMINI}),
    );
    assert_eq!(chosen["live_streaming_engine"], GEMINI);
    let (ready, last) = streamed(&host, &unnamed);
    assert_eq!(
        (ready["engine"].clone(), last["engine"].clone()),
        (json!(GEMINI), json!(GEMINI))
    );
    gemini_streams
        .recv_timeout(Duration::from_secs(20))
        .unwrap();

    // Gemini closed for quota during setup: Scribe hears the stream, the early audio too.
    let (ready, last) = streamed(&host, &unnamed);
    assert_eq!(ready["engine"], SCRIBE, "{ready}");
    assert_eq!(last["text"], "Ask Koko about Ringerikskraft.");
    let taken = scribe_streams
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(taken.end.told()[0]["audio_base_64"], "AQIDBA==");
}
