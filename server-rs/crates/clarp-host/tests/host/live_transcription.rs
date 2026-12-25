//! What Gemini Live is told to listen for on `WS /transcribe/live`: the compiled `listen_for`
//! words of the chat the stream names, as a recording of that chat gets them, and no chat's
//! words for a stream that names none. Gemini and Claude Code are stand-ins.

use super::*;

/// A stand-in Claude Code that answers nothing: the chat is read for its words, never curated.
const CLAUDE: &str = "#!/bin/sh\nexit 0\n";

/// A stand-in Gemini Live for `legs` streams: it takes the setup and, after `audioStreamEnd`,
/// says it heard a turn. Each stream is an end the test holds.
fn stand_in_gemini_live(legs: usize) -> (String, std::sync::mpsc::Receiver<End>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}/bidi", listener.local_addr().unwrap());
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..legs {
            let (stream, _) = listener.accept().unwrap();
            let answers: Answers = Arc::new(|said| {
                if said.get("setup").is_some() {
                    return Some(json!({"setupComplete": {}}));
                }
                (said["realtimeInput"]["audioStreamEnd"] == true)
                    .then(|| json!({"serverContent": {"turnComplete": true}}))
            });
            send.send(End::of(tungstenite::accept(stream).unwrap(), answers))
                .unwrap();
        }
    });
    (address, recv)
}

/// The words Gemini was told to listen for on one stream that starts with `start`, once that
/// stream has ended with a `final`.
fn listened_for(
    host: &Host,
    gemini: &std::sync::mpsc::Receiver<End>,
    start: &Value,
) -> Vec<String> {
    let phone = End::of_a_phone(socket_at(host, "", "/transcribe/live").unwrap());
    phone.says(start);
    let upstream = gemini.recv_timeout(Duration::from_secs(20)).unwrap();
    phone.told_of("ready", 1);
    phone.says(&json!({"type": "end"}));
    assert_eq!(phone.told_of("final", 1)[0]["text"], "");
    let setup = upstream
        .told()
        .into_iter()
        .find(|said| said.get("setup").is_some())
        .unwrap();
    let words = &setup["setup"]["inputAudioTranscription"]["customVocabulary"];
    let words = words.as_array().cloned().unwrap_or_default();
    words
        .iter()
        .map(|word| word.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_live_stream_listens_for_the_words_of_the_chat_it_names_and_no_other() {
    let place = Place::new("live-transcription-vocabulary");
    let claude = place.root.join("claude.sh");
    write_program(&claude, CLAUDE);
    let (gemini, streams) = stand_in_gemini_live(2);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_GEMINI_LIVE_ENDPOINT", gemini.as_str()),
            ("GEMINI_API_KEY", "fixture-gemini"),
        ],
    );
    let koko = host.new_agent("Koko");
    host.send(&koko, "ask about the Ringerikskraft demo", "m-1");
    wait_for("the message in the chat", || {
        host.get(&format!("/log?session={koko}"))
            .to_string()
            .contains("Ringerikskraft")
    });

    let named = json!({"type": "start", "sample_rate": 16000, "session": koko});
    let words = listened_for(&host, &streams, &named);
    assert!(words.contains(&"Ringerikskraft".to_string()), "{words:?}");
    assert!(words.contains(&"Koko".to_string()), "{words:?}");
    // The run that recorded the words keeps what the stream heard, as a recording's does.
    let runs = host.get(&format!("/vocab/runs?session={koko}&limit=1"))["runs"].clone();
    assert_eq!(runs[0]["model"], "gemini-transcribe-live-1", "{runs}");
    assert!(
        runs[0]["payload"]
            .as_str()
            .unwrap()
            .contains("Ringerikskraft"),
        "{runs}"
    );

    let unnamed = json!({"type": "start", "sample_rate": 16000});
    let words = listened_for(&host, &streams, &unnamed);
    assert!(!words.contains(&"Ringerikskraft".to_string()), "{words:?}");
    assert!(words.contains(&"Koko".to_string()), "{words:?}");
}
