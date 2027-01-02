//! A call whose agent thinks behind the live voice (feature `oracle_agent_mind`, Host contract
//! 311): the agent's tool gets the user's words with what was heard, what it writes goes to the
//! voice at once, and the chat shows the user's words alone.

use super::bound_privacy::{agent_id, first_turn_token};
use super::oracle_webrtc::{ADMIN, AUDIO, Live, PATH, stand_in};
use super::*;

const RESTS: &str = "has finished with what the user last said";

/// A Host whose calls go over this voice, and whose agents' tool answers what it is told.
fn host_of(place: &Place, live: &Live) -> Host {
    let claude = place.root.join("claude");
    // It answers with the user's words alone. One asked to ponder says nothing for a minute.
    let begins = "if not text.startswith(\"hold\"):";
    let ponders = "if text.rstrip().endswith(\"ponder\"):\n    import time\n    time.sleep(60)\n";
    let program_text = spoken_when_asked::CLAUDE
        .replace(begins, &format!("{ponders}{begins}"))
        .replace(
            "answer(first, text, first)",
            "answer(first, text.rsplit(\"\\n\\n\", 1)[-1], first)",
        );
    assert!(program_text.contains("time.sleep") && program_text.contains("rsplit"));
    program(&claude, &program_text);
    place.start_without(
        ADMIN,
        &[],
        &[
            ("CLARP_OPENAI_BASE_URL", &live.address),
            ("OPENAI_API_KEY", "local-live-key"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
        &["GEMINI_API_KEY", "CLARP_LIVE_ENDPOINT"],
    )
}

/// Somebody speaks in a call. In one that a phone of the user's opened it is on their word that the
/// agent works, and it may make a link. In one that an agent's tool opened it has to ask them.
#[test]
fn a_call_that_an_agents_tool_opened_is_not_the_word_of_its_user() {
    let live = stand_in();
    let place = Place::new("oracle-agent-mind-whose-word");
    let host = host_of(&place, &live);
    let other = host.new_agent("Other");
    host.send(&other, "hello", "hello");
    wait_for("the other agent's turn", || host.state(&other) == "done");
    let (phone, _) = pair(&host, "Phone", "full");
    let tools = clarp_host::tool_token(ADMIN);
    let turn = first_turn_token(&place, &agent_id(&host, &other));
    for (name, key, turn, may) in [
        ("Theirs", &phone, "", true),
        ("Opened", &tools, turn.as_str(), false),
    ] {
        let made = host.post("/agents", json!({ "name": name, "backend": "claude" }));
        let session = made["session"].as_str().unwrap();
        let trip = json!({ "session": session, "type": "document", "title": "Our trip",
            "payload": { "content": "Made up." } });
        let (status, made) = host.ask("POST", "/artifacts", Some(&trip));
        assert_eq!(status, 201, "{made}");
        let trip = made["artifact"]["artifact_id"].clone();
        let offer = json!({ "attempt_id": name, "sdp": AUDIO, "mode": "api",
            "oracle_session": session, "delegation_strategy": "agent_mind" });
        let mut headers = vec![("content-type", "application/json")];
        if !turn.is_empty() {
            headers.push(("x-clarp-turn", turn));
        }
        let offer = offer.to_string();
        let opened = fetch(&host, key, "POST", PATH, &headers, offer.as_bytes());
        assert_eq!(opened.status, 200, "{}", opened.text());
        let socket = live.sockets.recv_timeout(Duration::from_secs(5)).unwrap();
        socket.says(
            &json!({ "type": "session.input_transcript.delta", "event_id": "one",
            "delta": "Share our trip, ponder", "start_ms": 100, "end_ms": 200 }),
        );
        wait_for("the agent at work", || host.state(session) == "thinking");
        let token = first_turn_token(&place, &agent_id(&host, session));
        let asked = json!({ "tool": "pod-agent-artifacts", "argv": ["link", trip],
            "env": { "CLARP_PROVIDER_TURN": token } });
        let tried = host.post("/tools/run", asked).to_string();
        // No server for links is set up here, which it is told only once it may make one.
        let has_leave = tried.contains("is not set up on this computer");
        assert_eq!(has_leave, may, "{tried}");
        assert_eq!(tried.contains("this is your user's to decide"), !may);
    }
}

#[test]
fn the_agent_hears_the_call_and_its_words_go_to_the_voice() {
    let live = stand_in();
    let place = Place::new("oracle-agent-mind");
    let host = host_of(&place, &live);
    let made = host.post(
        "/agents",
        json!({ "name": "Mind Fixture", "backend": "claude" }),
    );
    let session = made["session"].as_str().unwrap();
    let (phone, _) = pair(&host, "Phone", "full");

    let can = &host.get("/oracle/status")["v2"];
    assert_eq!(can["agent_mind"], true);
    assert_eq!(can["voice_usd_per_minute"], 0.05);
    let has = host.get("/server-info");
    assert_eq!(has["contract"]["features"]["oracle_agent_mind"], 311);

    let offer = |attempt: &str, contact: &str| {
        let asked = json!({ "attempt_id": attempt, "sdp": AUDIO, "mode": "api",
            "oracle_session": contact, "delegation_strategy": "agent_mind" });
        host.ask_as(&phone, "POST", PATH, Some(&asked))
    };
    // It is a call with an agent of the user's, and never becomes another kind of call.
    assert_eq!(offer("nobody", "").0, 400);
    assert_eq!(offer("unknown", "nobody").0, 400);
    assert!(live.requests.try_recv().is_err());

    let (status, created) = offer("mind", session);
    assert_eq!(status, 200, "{created}");
    let posted = live.requests.recv_timeout(Duration::from_secs(5)).unwrap();
    let told = posted["session"]["instructions"].as_str().unwrap();
    assert!(told.starts_with("You are Mind Fixture,"), "{told}");
    assert!(told.contains("the voice of a mind in two parts"), "{told}");
    let socket = live.sockets.recv_timeout(Duration::from_secs(5)).unwrap();

    let said = |who: &str, words: &str, at: i64| {
        socket.says(
            &json!({ "type": format!("session.{who}_transcript.delta"), "delta": words,
            "event_id": format!("{who}-{at}"), "start_ms": at, "end_ms": at + 100 }),
        );
    };
    // Everything the tool was handed with the newest message.
    let handed = || {
        let kept = std::fs::read_to_string(place.root.join("handed")).unwrap_or_default();
        let last = kept.lines().last().unwrap_or("[]").to_owned();
        let texts: Vec<String> = serde_json::from_str(&last).unwrap();
        texts.join("\n")
    };
    let rested = |times: usize| {
        wait_for("the voice to hear that the agent is done", || {
            let facts = socket.of_kind("session.thinking.append");
            let rests = facts.iter().filter_map(|one| one["content"].as_str());
            rests.filter(|fact| fact.contains(RESTS)).count() == times
        });
    };

    said("input", "Is the build", 100);
    said("input", " green?", 200);
    let written = socket.told_with("session.commentary.append", "Is the build green?");
    assert_eq!(written["content"], "Is the build green?");
    let told = handed();
    assert!(told.contains("the deeper mind of the agent"), "{told}");
    assert!(told.contains("- Nothing yet."), "{told}");
    rested(1);
    // The chat has what the user said, and nothing of what the tool was told beside it.
    let rows = host.turns(session);
    let mine: Vec<&Value> = rows.iter().filter(|row| row["role"] == "user").collect();
    assert_eq!(mine.len(), 1, "{rows:?}");
    assert_eq!(mine[0]["text"], "Is the build green?");

    // The voice is spoken over. The agent hears what the user heard, and leaves it at that.
    socket.says(&json!({"type":"conversation.delegation.created","delegation":{"id":"del_1"}}));
    said("output", "The build is", 1_000);
    socket.says(&json!({ "type": "session.output_audio.interrupted" }));
    said("input", "SILENT", 1_200);
    rested(2);
    let told = handed();
    assert!(
        told.contains("Heard by the user, until they spoke over it: \"The build is\""),
        "{told}"
    );
    assert!(
        told.contains("given to the voice: \"Is the build green?\""),
        "{told}"
    );
    assert_eq!(socket.of_kind("session.commentary.append").len(), 1);

    // Said over a thought, the new words stop it and bring the old ones along.
    said("input", "Check the tests, ponder", 2_000);
    wait_for("the thought", || handed().contains("Check the tests"));
    said("input", "Only the lints.", 9_000);
    let written = socket.told_with("session.commentary.append", "Only the lints.");
    assert_eq!(written["delegation_id"], "del_1");
    let told = handed();
    assert!(told.contains("You were still at work"), "{told}");
    assert!(told.contains("had not begun to answer:\n- \"Check the tests, ponder\""));
    rested(3);

    // The timeline keeps both sides, and no voice of the Host's own spoke.
    let kept = |event: &str| {
        let path = format!("/voice-events?session={session}&event={event}");
        host.get(&path)["events"].as_array().unwrap().len()
    };
    wait_for("the voice timeline", || {
        (kept("mind_asked"), kept("mind_wrote")) == (4, 3)
    });
    let closed = host.ask_as(
        &phone,
        "POST",
        &format!("{PATH}/close"),
        Some(&json!({ "attempt_id": "mind" })),
    );
    assert_eq!(closed.0, 200, "{}", closed.1);
    // The price of the minutes is on the receipt.
    assert!(closed.1["usage"]["voice_estimate_usd"].is_number());
}
