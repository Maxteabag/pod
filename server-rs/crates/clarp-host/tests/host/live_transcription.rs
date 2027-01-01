//! What Gemini Live is told to listen for on `WS /transcribe/live`: the list a model curated
//! for the chat the stream names, as a recording of that chat gets it, and the whole Host's for
//! a stream that names none. Gemini and Claude Code are stand-ins.

use super::*;

/// A stand-in Claude Code that curates one list for a chat and another for the whole Host.
pub(crate) const CLAUDE: &str = r#"#!/bin/sh
case "$*" in
  "auth status") echo '{"loggedIn":true}'; exit 0 ;;
  *"You curate the vocabulary list"*) ;;
  *) exit 0 ;;
esac
if grep -q "<agent_spoken_to>(none"; then
  echo '["Kestrelite"]'
else
  echo '["Rimfrostskraft", "Koko"]'
fi
"#;

/// A stand-in Gemini Live for `legs` streams: it takes the setup and, after `audioStreamEnd`,
/// says it heard a turn. Each stream is an end the test holds.
pub(crate) fn stand_in_gemini_live(legs: usize) -> (String, std::sync::mpsc::Receiver<End>) {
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

/// What a recording for this chat (none: for no chat) would be told to listen for.
pub(crate) fn previewed(host: &Host, session: &str) -> String {
    let path = format!("/vocab/preview?session={session}&model=google:gemini-transcribe-live-1");
    host.get(&path)["payload"].as_str().unwrap().to_string()
}

#[test]
fn a_live_stream_listens_for_the_curated_list_alone() {
    let place = Place::new("live-transcription-vocabulary");
    let claude = place.root.join("claude.sh");
    write_program(&claude, CLAUDE);
    let (gemini, streams) = stand_in_gemini_live(4);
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
    // Agents nobody curated into a list: no engine is told of them.
    host.new_agent("Orchid");
    host.new_agent("Sequoia");
    host.send(&koko, "ask about the Rimfrostskraft demo", "m-1");
    wait_for("the message in the chat", || {
        host.get(&format!("/log?session={koko}"))
            .to_string()
            .contains("Rimfrostskraft")
    });

    // No list is there yet: the stream does not wait for one, and is given no roster instead.
    let named = json!({"type": "start", "sample_rate": 16000, "session": koko});
    assert_eq!(listened_for(&host, &streams, &named), Vec::<String>::new());
    wait_for("the curated lists", || {
        !previewed(&host, &koko).is_empty() && !previewed(&host, "").is_empty()
    });

    // The chat's list as the model wrote it, hands-free or not.
    let hands_free = json!({
        "type": "start", "sample_rate": 16000, "session": koko, "hands_free": true,
    });
    for start in [&named, &hands_free] {
        assert_eq!(
            listened_for(&host, &streams, start),
            ["Rimfrostskraft", "Koko"]
        );
    }
    // The run that recorded the words keeps what the stream heard, as a recording's does.
    let runs = host.get(&format!("/vocab/runs?session={koko}&limit=1"))["runs"].clone();
    assert_eq!(runs[0]["model"], "gemini-transcribe-live-1", "{runs}");
    assert_eq!(runs[0]["payload"], "Rimfrostskraft, Koko", "{runs}");
    assert_eq!(runs[0]["included"][0]["pack"], "curated", "{runs}");

    // A stream that names no chat has the whole Host's.
    let unnamed = json!({"type": "start", "sample_rate": 16000});
    assert_eq!(listened_for(&host, &streams, &unnamed), ["Kestrelite"]);
}
