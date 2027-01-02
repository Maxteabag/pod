//! What an agent has written down is heard as the agent's own, whichever chat is open, and nobody
//! takes the words for the user's.

use super::client_control::by_agent::HeldTurns;
use super::*;

const OWNER: &str = "transcription-owner";
const SAID: &str = "What was said there.";

/// The language that the engine in the cloud was told for each clip that reached it.
fn languages(cloud: &Mutex<Vec<String>>) -> Vec<String> {
    let told = |request: &String| {
        let (_, told) = request
            .split_once("name=\"language_code\"\r\n\r\n")
            .unwrap();
        told.split_once("\r\n").unwrap().0.to_owned()
    };
    cloud.lock().unwrap().iter().map(told).collect()
}

/// Sends a clip of seven bytes, as an app of the user's or as a tool of an agent's.
fn sends(host: &Host, token: &str, more: &[(&str, &str)]) -> (u16, Value) {
    let mut headers = vec![("Content-Type", "audio/flac")];
    headers.extend(more);
    let reply = fetch(host, token, "POST", "/transcribe", &headers, b"a piece");
    (reply.status, serde_json::from_slice(&reply.body).unwrap())
}

#[test]
fn what_an_agent_has_written_down_is_heard_as_its_own_and_kept_nowhere() {
    let place = Place::new("transcription-sent");
    let worker = place.root.join("worker.sh");
    std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
    let (scribe, cloud) = scribe_stand_in(r#"{"text":"What was said there.","words":[]}"#);
    let turns = HeldTurns::new(&place);
    let claude = place.root.join("claude");
    let host = place.start_in(
        OWNER,
        &[
            "--accounts",
            "none",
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
            ("ELEVEN_API_KEY", "stand-in-scribe"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    let agent = |name: &str, cloud: bool| {
        let asked = json!({ "name": name, "backend": "claude", "cloud_speech": cloud });
        let made = host.post("/agents", asked);
        made["session"].as_str().unwrap().to_owned()
    };
    let (open, writer) = (host.new_agent("Open"), agent("Writer", true));
    // Whoever is kept off the cloud is heard only where this computer's engine is chosen too.
    host.post(
        "/transcription-providers",
        json!({
            "engines": "elevenlabs:scribe_v3,local",
            "language": "en",
            "retain_audio": true,
            "agent_languages": { (open.as_str()): "de", (writer.as_str()): "no" },
        }),
    );
    host.post("/select", json!({ "session": open }));
    let tools = clarp_host::tool_token(OWNER);
    let sent = |more: &[(&str, &str)]| sends(&host, &tools, more);
    let named = |session: &str| ("X-Transcription-Session", session.to_owned());

    // Whose it is does not show. Here every agent is heard as the Host hears, so this is as well.
    let (status, said) = sent(&[]);
    assert_eq!((status, &said["text"]), (200, &json!(SAID)), "{said}");

    // An agent's own, in its language, whether it names itself or not.
    host.send(&writer, "Write it down.", "m-1");
    let turn = turns.begins();
    for chat in ["", &writer] {
        let (name, chat) = named(chat);
        let (status, said) = sent(&[("X-Clarp-Turn", &turn), (name, &chat)]);
        assert_eq!((status, &said["text"]), (200, &json!(SAID)), "{said}");
        assert_eq!(said["stt"]["effective_engine"], "elevenlabs:scribe_v3");
        assert_eq!(said["herald_consumed"], false);
        assert!(said["vocab_run_id"].is_null(), "{said}");
    }
    turns.ends();
    assert_eq!(languages(&cloud), ["en", "no", "no"]);

    // Once one is kept off cloud speech, what shows no turn may be from there.
    let quiet = agent("Quiet", false);
    for chat in ["", &open, &writer] {
        let (name, chat) = named(chat);
        let (status, said) = sent(&[(name, &chat)]);
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("verified_turn_required")),
            "{said}"
        );
    }
    // With its turn it has the engine of this computer, whomever it names.
    host.send(&quiet, "Write it down.", "m-2");
    let turn = turns.begins();
    wait_for("the engine of this computer", || {
        sent(&[("X-Clarp-Turn", &turn)]).0 == 200
    });
    for chat in ["", &quiet, &open] {
        let (name, chat) = named(chat);
        let (status, said) = sent(&[("X-Clarp-Turn", &turn), (name, &chat)]);
        let heard_here = json!("Open the log of 7 bytes.");
        assert_eq!((status, &said["text"]), (200, &heard_here), "{said}");
    }
    turns.ends();
    assert_eq!(cloud.lock().unwrap().len(), 3);
    // A janitor goes on as it does, by its name alone.
    let sweeper = host.new_agent("Sweeper");
    host.post("/janitors", json!({ "session": sweeper }));
    assert_eq!(sent(&[("X-Transcription-Session", &sweeper)]).0, 200);

    // Nothing of all that is kept.
    let clips = || {
        std::fs::read_dir(place.root.join("data/heard"))
            .map(|all| all.flatten().count())
            .unwrap_or(0)
    };
    let timeline = || host.get("/voice-events").to_string();
    let runs = |session: &str| {
        let runs = host.get(&format!("/vocab/runs?session={session}&limit=5"));
        runs["runs"].as_array().unwrap().len()
    };
    assert_eq!(clips(), 0);
    assert!(!timeline().contains(SAID), "{}", timeline());
    assert_eq!([&open, &writer, &quiet].map(|chat| runs(chat)), [0; 3]);

    // What the user says to their own app is for the chat that is open, as it was.
    let (status, said) = sends(&host, OWNER, &[]);
    assert_eq!((status, &said["text"]), (200, &json!(SAID)), "{said}");
    assert_eq!(languages(&cloud), ["en", "no", "no", "en", "de"]);
    assert_eq!((clips(), runs(&open)), (1, 1));
    wait_for("it on the timeline", || timeline().contains(SAID));
}

/// Where the chosen engine is out of credits, a chat hears once that another one wrote down what
/// its user said. Of a clip that an agent sent the user knows nothing.
#[test]
fn no_chat_hears_of_the_backup_for_an_agents_clip() {
    let place = Place::new("transcription-sent-backup");
    let worker = place.root.join("worker.sh");
    std::fs::write(&worker, WHISPER_STAND_IN).unwrap();
    let (router, _) = speech_reply_stand_in("402 Payment Required", "{}");
    let host = place.start_in(
        OWNER,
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
    let chat = host.new_agent("Listener");
    let chosen = "openrouter:microsoft/mai-transcribe-2.5";
    host.post(
        "/transcription-settings",
        json!({ "engines": chosen, "language": "en" }),
    );
    let named = [("X-Transcription-Session", chat.as_str())];
    let told = || {
        let log = host.get(&format!("/log?session={chat}&limit=100"));
        log["turns"].as_array().unwrap().len()
    };
    let tools = clarp_host::tool_token(OWNER);
    wait_for("the backup", || sends(&host, &tools, &named).0 == 200);
    let (_, said) = sends(&host, &tools, &named);
    assert_eq!(said["stt"]["backup_for"], chosen, "{said}");
    assert_eq!(told(), 0);
    let (status, said) = sends(&host, OWNER, &named);
    assert_eq!(status, 200, "{said}");
    assert_eq!(told(), 1);
}
