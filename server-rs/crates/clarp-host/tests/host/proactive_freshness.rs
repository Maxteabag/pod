//! What a check found is held against the chat as it is right before it is said: said as it was
//! written where nothing came since, let go or worded anew where something did, and said aloud where
//! the user is in a call with the agent, in the language it was written in.

use super::proactive_thinking::{CLAUDE, checks, taps};
use super::*;

mod proactive_in_call;

const FOUND: &str = "On second thought: ask for the statement first.";
const ANEW: &str = "Circling back to earlier: ask first.";
const IN_A_CALL: &str = "in a live voice call with this agent right now";

fn turn_on(host: &Host, more: Value) {
    let mut settings = json!({"second_thought_enabled": true, "audit_log": true,
                              "quiet_hours_start": 0, "quiet_hours_end": 0});
    settings
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let (status, changed) = host.ask("PUT", "/proactive-settings", Some(&settings));
    assert_eq!(status, 200, "{changed}");
}

fn trail(host: &Host) -> Vec<Value> {
    let trail = host.get("/proactive-audit");
    let mut entries = trail["entries"].as_array().unwrap().clone();
    entries.retain(|entry| entry["track"] != "deep_research");
    entries
}

/// What the model was asked once more, before something was said.
fn judged(place: &Place) -> Vec<String> {
    let prompts = checks(place).into_iter();
    let prompts = prompts.map(|check| check["prompt"].as_str().unwrap().to_owned());
    prompts
        .filter(|prompt| prompt.contains("<since>"))
        .collect()
}

fn turns_begun(place: &Place) -> usize {
    let sent = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap_or_default();
    sent.lines().count()
}

fn mark(place: &Place, name: &str) {
    std::fs::write(place.root.join(name), "").unwrap();
}

fn unmark(place: &Place, name: &str) {
    std::fs::remove_file(place.root.join(name)).unwrap();
}

fn started(name: &str, program_text: &str) -> (Place, Host, String) {
    let place = Place::new(name);
    let claude = place.root.join("claude");
    program(&claude, program_text);
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    (place, host, session)
}

/// Nothing came since: it is said as it was written, and no model is asked again.
#[test]
fn a_finding_of_a_chat_that_stands_still_is_said_at_once_as_it_was_written() {
    let (place, host, session) = started("fresh-still", CLAUDE);
    turn_on(&host, json!({}));
    host.send(&session, "What is here?", "still-1");
    wait_for("the finding in the chat", || {
        taps(&host, &session, "second_thought").len() == 1
    });
    wait_for("the trail", || trail(&host).len() == 1);
    let entry = trail(&host).remove(0);
    assert_eq!(
        (&entry["outcome"], &entry["message_preview"]),
        (&json!("spoke"), &json!(FOUND))
    );
    assert!(entry.get("freshness").is_none(), "{entry}");
    assert!(judged(&place).is_empty(), "{:?}", judged(&place));
}

/// The chat went on while the check looked: its model reads all of that. What is settled is let
/// go, what still matters is worded anew, and the trail says which.
#[test]
fn a_finding_the_chat_overtook_is_let_go_or_worded_anew() {
    for (moot, outcome, freshness) in [
        (true, "silent: no longer matters", "dropped"),
        (false, "spoke", "recalibrated"),
    ] {
        let (place, host, session) = started(&format!("fresh-{freshness}"), CLAUDE);
        turn_on(&host, json!({}));
        mark(&place, "hold");
        if moot {
            mark(&place, "moot");
        }
        host.send(&session, "What is here?", "over-1");
        wait_for("the check", || checks(&place).len() == 1);
        let long = format!("Never mind. {} It is all paid now.", "More. ".repeat(900));
        host.send(&session, &long, "over-2");
        wait_for("the second answer", || {
            let rows = host.turns(&session);
            rows.iter().filter(|row| row["text"] == "One file.").count() == 2
                && host.state(&session) == "done"
        });
        mark(&place, "go");
        wait_for("the trail", || {
            trail(&host).iter().any(|entry| entry["outcome"] == outcome)
        });
        let entries = trail(&host);
        let entry = entries.iter().find(|entry| entry["outcome"] == outcome);
        assert_eq!(entry.unwrap()["freshness"], freshness, "{entries:?}");
        let asked = judged(&place);
        assert_eq!(asked.len(), 1, "{asked:?}");
        // Whole, to its last word, with the work it led to.
        assert!(asked[0].contains("It is all paid now."), "{}", asked[0]);
        assert!(
            asked[0].contains("- Bash [ok]: ls -> a.txt"),
            "{}",
            asked[0]
        );
        assert!(!asked[0].contains(IN_A_CALL), "{}", asked[0]);
        let rows = host.turns(&session);
        let said: Vec<&Value> = rows
            .iter()
            .filter(|row| row["proactive"] == "second_thought")
            .map(|row| &row["text"])
            .collect();
        assert_eq!(said, if moot { vec![] } else { vec![ANEW] });
    }
}

/// A sweep reads many chats for minutes. What it wants to say in one that went on is weighed as
/// well, by what came after the sweep had read it.
#[test]
fn a_tap_of_a_sweep_is_let_go_where_its_chat_settled_it() {
    let (place, host, session) = started("fresh-sweep", CLAUDE);
    host.send(&session, "What is here?", "sweep-1");
    wait_for("the turn", || host.state(&session) == "done");
    turn_on(
        &host,
        json!({"second_thought_enabled": false, "lingering_enabled": true}),
    );
    mark(&place, "hold");
    mark(&place, "moot");
    host.kill();
    let claude = place.root.join("claude");
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    let host = place.start_in("", &[], &world);
    wait_for("the sweep", || checks(&place).len() == 1);
    host.send(&session, "I read the README just now.", "sweep-2");
    wait_for("the second answer", || {
        turns_begun(&place) == 2 && host.state(&session) == "done"
    });
    mark(&place, "go");
    wait_for("the trail", || trail(&host).len() == 1);
    let entry = trail(&host).remove(0);
    assert_eq!(entry["outcome"], "silent: no longer matters", "{entry}");
    assert_eq!(
        (&entry["freshness"], &entry["track"]),
        (&json!("dropped"), &json!("lingering"))
    );
    let asked = judged(&place);
    assert_eq!(asked.len(), 1, "{asked:?}");
    let since = asked[0].split("<since>").nth(1).unwrap();
    assert!(since.contains("I read the README just now."), "{since}");
    assert!(!since.contains("What is here?"), "{since}");
    assert!(taps(&host, &session, "lingering").is_empty());
}

/// Each answer is followed by the next message at once, so there never is a pause. The finding
/// waits for two answers, is weighed against the chat as it is then, and is said while the agent is
/// at work on the third.
#[test]
fn a_chat_without_a_pause_does_not_hold_a_finding_for_ever() {
    // Each turn works for as long as the mark with its number is there.
    let begins = "while (root / \"busy\").exists():";
    let numbered = "nth = len((root / \"prompts.jsonl\").read_text().splitlines())\n\
                    while (root / f\"busy-{nth}\").exists():";
    let program_text = CLAUDE.replace(begins, numbered);
    assert_ne!(program_text, CLAUDE);
    let (place, host, session) = started("fresh-no-pause", &program_text);
    host.post("/send-settings", json!({ "while_busy": "after_turn" }));
    turn_on(&host, json!({}));
    for name in ["hold", "busy-2", "busy-3", "busy-4"] {
        mark(&place, name);
    }
    host.send(&session, "What is here?", "chain-1");
    wait_for("the check", || checks(&place).len() == 1);
    host.send(&session, "Never mind. Two.", "chain-2");
    wait_for("the second turn", || turns_begun(&place) == 2);
    mark(&place, "go");
    wait_for("the finding to wait", || trail(&host).len() == 1);
    assert_eq!(trail(&host)[0]["outcome"], "held: the agent is answering");
    host.send(&session, "Never mind. Three.", "chain-3");
    unmark(&place, "busy-2");
    wait_for("the third turn", || turns_begun(&place) == 3);
    std::thread::sleep(Duration::from_secs(3));
    assert!(taps(&host, &session, "second_thought").is_empty());
    host.send(&session, "Never mind. Four.", "chain-4");
    unmark(&place, "busy-3");
    wait_for("the finding, with the fourth turn at work", || {
        taps(&host, &session, "second_thought").len() == 1
    });
    assert_eq!(turns_begun(&place), 4);
    assert_ne!(host.state(&session), "done");
    let asked = judged(&place).pop().unwrap();
    assert!(asked.contains("Never mind. Four."), "{asked}");
    assert!(asked.contains("(has not answered this yet)"), "{asked}");
    unmark(&place, "busy-4");
}

/// A phone in a call with an agent whose lines the stand-in for Cartesia speaks.
struct Called {
    place: Place,
    host: Host,
    voice: StandInVoice,
    session: String,
    phone: String,
    call_id: String,
}

fn called(name: &str) -> Called {
    called_with(name, CLAUDE)
}

fn called_with(name: &str, program_text: &str) -> Called {
    called_in(name, program_text, &[])
}

fn called_in(name: &str, program_text: &str, more: &[(&str, &str)]) -> Called {
    let place = Place::new(name);
    let claude = place.root.join("claude");
    program(&claude, program_text);
    let voice = cartesia_stand_in(vec![23; 2000]);
    let owners = place.root.join("synthetic-voice.toml");
    std::fs::write(
        &owners,
        "[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='fixture'\n",
    )
    .unwrap();
    let mut world = vec![
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_CARTESIA_ENDPOINT", voice.address.as_str()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    world.extend(more);
    let speech = ["--speech-keys", owners.to_str().unwrap()];
    let host = place.start_in("test-only", &speech, &world);
    let made = host.post(
        "/agents",
        json!({"name": "Reader", "backend": "claude", "voice_id": "{\"cartesia\":\"fixture\"}"}),
    );
    let session = made["session"].as_str().unwrap().to_owned();
    turn_on(&host, json!({}));
    let (phone, _) = pair(&host, "Phone", "full");
    let asked = json!({ "agents": [session.as_str()], "request_id": "call-1" });
    let (status, call) = host.ask_as(&phone, "POST", "/calls", Some(&asked));
    assert_eq!(status, 200, "{call}");
    let call_id = call["call"]["call_id"].as_str().unwrap().to_owned();
    Called {
        place,
        host,
        voice,
        session,
        phone,
        call_id,
    }
}

/// In a call with the agent the finding is worded for the ear although nothing else came, said in
/// the agent's voice as a clip of that call, kept in the chat in the same words, and told to the
/// agent in its next turn.
#[test]
fn a_finding_is_said_aloud_in_the_call_and_kept_in_the_chat() {
    let Called {
        place,
        host,
        voice,
        session,
        phone,
        call_id,
    } = called("fresh-call");
    let heard = host.listen_at(&format!("/events?token={phone}"));
    let clips = || -> Vec<Value> {
        let heard = heard.lock().unwrap();
        let clips = heard.iter().filter(|event| event["type"] == "audio");
        clips.cloned().collect()
    };

    host.send(&session, "What is here?", "call-1");
    wait_for("the clip of the finding", || clips().len() == 1);
    let clip = clips().remove(0);
    assert_eq!(clip["call_id"], call_id.as_str(), "{clip}");
    assert_eq!(clip["session"], session.as_str());
    assert!(clip.get("herald").is_none(), "{clip}");
    wait_for("the words at the engine", || !voice.asked().is_empty());
    let spoken = voice.asked().remove(0)["transcript"].clone();
    assert!(spoken.as_str().unwrap().contains(ANEW), "{spoken}");
    let asked = judged(&place);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains(IN_A_CALL), "{}", asked[0]);
    assert!(asked[0].contains("(Nothing was said in the chat since.)"));
    let rows = host.turns(&session);
    let tap = rows.iter().find(|row| row["proactive"] == "second_thought");
    assert_eq!(tap.unwrap()["text"], ANEW);
    // It counts as said once the phone played it to its end, and not before.
    wait_for("the trail", || trail(&host).len() == 2);
    assert_eq!(trail(&host)[0]["outcome"], "held: playing in the call");
    let played = json!({ "clip_id": clip["clip_id"], "status": "play-ok" });
    assert_eq!(host.ask("POST", "/clips/ack", Some(&played)).0, 200);
    wait_for("the trail of its being heard", || trail(&host).len() == 3);
    assert_eq!(trail(&host)[0]["outcome"], "spoke");
    let note = trail(&host)[0]["private_note"].clone();
    assert!(
        note.as_str()
            .unwrap()
            .ends_with("(Said aloud in the call.)"),
        "{note}"
    );

    // The agent knows what was said on its behalf; and out of the call a finding is not spoken.
    let ended = json!({ "call_id": call_id });
    let (status, over) = host.ask_as(&phone, "POST", "/calls/end", Some(&ended));
    assert_eq!(status, 200, "{over}");
    host.send(&session, "Go on.", "call-2");
    wait_for("the second finding", || {
        taps(&host, &session, "second_thought").len() == 2
    });
    let sent = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap();
    let told = sent.lines().nth(1).unwrap();
    assert!(
        told.contains("clarp-afterthoughts") && told.contains(ANEW),
        "{told}"
    );
    assert!(told.contains("They heard it in the call"), "{told}");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(clips().len(), 1, "{:?}", clips());
}

/// What is said in a call is pronounced as the language its model wrote it in, whatever language the
/// agent is set to be spoken to in; only where the model names none is it that one.
#[test]
fn a_finding_is_said_in_the_language_its_model_wrote_it_in() {
    let norwegian = "Forresten, den første ferja går klokka ni på søndager.";
    let english = "By the way, the first ferry leaves at nine on Sundays.";
    for (name, set, message, language, spoken) in [
        ("no", "en", norwegian, "no", "no"),
        ("en", "no", english, "en", "en"),
        ("unnamed", "no", norwegian, "", "no"),
    ] {
        let call = called(&format!("fresh-call-in-{name}"));
        call.host
            .post("/transcription-providers", json!({ "language": set }));
        let said = json!({ "message": message, "language": language });
        std::fs::write(call.place.root.join("said"), said.to_string()).unwrap();
        call.host
            .send(&call.session, "When does it leave?", "call-1");
        wait_for("the words at the engine", || !call.voice.asked().is_empty());
        let asked = call.voice.asked().remove(0);
        assert!(
            asked["transcript"].as_str().unwrap().contains(message),
            "{asked}"
        );
        assert_eq!(asked["language"], spoken, "{name}: {asked}");
    }
}

/// A call that a voice holds live plays no clips: the voice is handed the words, in a pause.
#[test]
fn a_finding_is_handed_to_the_voice_of_a_live_call() {
    const LIVE: &str = "agent_live_v1";
    let place = Place::new("fresh-live-call");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let voice = stand_in_live_voice();
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_LIVE_ENDPOINT", voice.address.as_str()),
        ("OPENAI_API_KEY", "a-key-of-the-test"),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    let host = place.start_in("test-only", &[], &world);
    let made = host.post("/agents", json!({"name": "Theo", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let agent_id = host.get("/agents/snapshot")["agents"][0]["agent_id"].clone();
    let calls = json!({ "user_call_default": "live", "user_call_opening": "Hei." });
    live_profile(&place, "theo", &session, calls);
    turn_on(&host, json!({}));
    let said = json!({ "language": "no" }).to_string();
    std::fs::write(place.root.join("said"), said).unwrap();
    let (phone, _) = pair(&host, "Phone", "full");
    let token = json!({ "token": "a1".repeat(32), "supported_conversation_modes": [LIVE] });
    let left = host.ask_as(&phone, "POST", "/calls/ring/voip-token", Some(&token));
    assert_eq!(left.0, 200, "{}", left.1);
    let call = json!({ "agent": agent_id, "request_id": "call-1", "client_nonce": "nonce-1" });
    let (status, called) = host.ask_as(&phone, "POST", "/calls/live", Some(&call));
    assert_eq!(status, 200, "{called}");
    let mut door = live_socket(&host, &phone);
    under_way(&mut door, &called["live"]);

    host.send(&session, "What is here?", "live-1");
    let handed = || -> Vec<String> {
        let told = voice.told.lock().unwrap();
        let handed = told
            .iter()
            .filter(|said| said["type"] == "session.commentary.append");
        handed
            .map(|said| said["content"].as_str().unwrap().to_owned())
            .collect()
    };
    wait_for("the words at the voice", || !handed().is_empty());
    assert!(handed()[0].ends_with(ANEW), "{:?}", handed());
    assert!(
        handed()[0].contains("in its own language: no."),
        "{:?}",
        handed()
    );
    assert!(judged(&place)[0].contains(IN_A_CALL));
    assert_eq!(taps(&host, &session, "second_thought").len(), 1);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(handed().len(), 1, "{:?}", handed());
    // Handed over is not said: it is once the voice was heard after that.
    assert_eq!(trail(&host).len(), 2);
    assert_eq!(trail(&host)[0]["outcome"], "held: playing in the call");
    let asks = clarp_kernel::python::b64encode(&[9u8; 640]);
    says(
        &mut door,
        &json!({ "type": "session.input_audio.append", "audio": asks }),
    );
    wait_for("the voice to be heard", || trail(&host).len() == 3);
    assert_eq!(trail(&host)[0]["outcome"], "spoke");
    drop(door);
}
