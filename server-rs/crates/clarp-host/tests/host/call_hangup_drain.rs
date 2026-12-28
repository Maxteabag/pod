//! What a user was saying when they hung up: one file a piece, declared in `host.rs`.

use super::*;

#[test]
fn what_was_being_said_in_a_call_when_it_ended_goes_to_who_was_spoken_to() {
    let place = Place::new("call-hangup-drain");
    let host = place.start_with_token("secret");
    let (theo, mike) = (host.new_agent("Theo"), host.new_agent("Mike"));
    let (phone, _) = pair(&host, "Phone", "full");
    let (other, _) = pair(&host, "Another phone", "full");
    let as_phone = |path: &str, said: Value| host.ask_as(&phone, "POST", path, Some(&said));
    let start = |agents: Value, request: &str| {
        let asked = json!({ "agents": agents, "request_id": request });
        let (status, started) = as_phone("/calls", asked);
        assert_eq!(status, 200, "{started}");
        started["call"]["call_id"].as_str().unwrap().to_string()
    };
    // What the user said, that is: the stand-in agent answers with the same words.
    let has = |session: &str, text: &str| {
        let talk = host.conversation(session);
        let theirs = talk.iter().filter(|(role, _)| role == "user");
        theirs.filter(|(_, said)| said == text).count()
    };
    let call = start(json!([theo, mike]), "one");
    let (status, _) = as_phone("/calls/switch", json!({ "agent": mike, "call_id": call }));
    assert_eq!(status, 200);
    let (status, ended) = as_phone("/calls/end", json!({ "call_id": call }));
    assert_eq!((status, &ended["call"]["state"]), (200, &json!("ended")));

    let spoken = |token: &str, session: &str, text: &str, id: &str| {
        let said = json!({
            "session": session, "text": text, "call_id": call, "client_msg_id": id,
            "input_kind": "voice", "utterance_id": format!("utterance-{id}"),
        });
        host.ask_as(token, "POST", "/send", Some(&said))
    };
    // It was for the one it names; where it names nobody of the call, for who had the floor.
    let (status, taken) = spoken(&phone, &theo, "the last word to Theo", "late-1");
    assert_eq!((status, &taken["session"]), (200, &json!(theo)), "{taken}");
    let (status, taken) = spoken(&phone, "nobody", "the last word of all", "late-2");
    assert_eq!((status, &taken["session"]), (200, &json!(mike)), "{taken}");
    // Sent again, because its answer was lost, it is not said twice.
    let (status, again) = spoken(&phone, &theo, "the last word to Theo", "late-1");
    assert_eq!(status, 200, "{again}");
    wait_for("the last words in their chats", || {
        has(&theo, "the last word to Theo") == 1 && has(&mike, "the last word of all") == 1
    });
    // The call stays as it ended, and is nobody else's.
    let (_, still) = as_phone("/calls/end", json!({ "call_id": call }));
    assert_eq!(still["changed"], false);
    assert_eq!(still["call"]["revision"], ended["call"]["revision"]);
    assert_eq!(still["call"]["floor"], "");
    let (status, refused) = spoken(&other, &theo, "not theirs", "late-3");
    assert_eq!((status, &refused["error"]), (409, &json!("call ended")));
    // What is written after the end was not being said in it.
    let typed = json!({ "session": theo, "text": "typed", "call_id": call, "input_kind": "text" });
    let (status, refused) = as_phone("/send", typed);
    assert_eq!((status, &refused["error"]), (409, &json!("call ended")));

    // The next call is up: what was being said in the one before is still that one's.
    let next = start(json!([mike]), "two");
    let (status, taken) = spoken(&phone, &theo, "a word from before", "late-4");
    assert_eq!((status, &taken["session"]), (200, &json!(theo)), "{taken}");
    let (_, up) = host.ask_as(&phone, "GET", "/calls", None);
    assert_eq!(up["call"]["call_id"], next.as_str());
    assert_eq!(up["call"]["floor"], mike.as_str());
    wait_for("the word from before in its chat", || {
        has(&theo, "a word from before") == 1
    });
    assert_eq!(has(&theo, "typed") + has(&theo, "not theirs"), 0);
}

/// How the phone's side of a live call comes to an end.
#[derive(Clone, Copy, PartialEq)]
enum HangsUp {
    OnItsSocket,
    Beside,
    IsLost,
}

#[test]
fn the_last_words_of_a_live_call_are_kept_before_anybody_is_told_that_it_is_over() {
    const LIVE: &str = "agent_live_v1";
    let place = Place::new("live-hangup-drain");
    let voice = stand_in_oracle_voice();
    let world = [
        ("CLARP_LIVE_ENDPOINT", voice.address.as_str()),
        ("OPENAI_API_KEY", "a-key-of-the-test"),
    ];
    let host = place.start_in("test-only", &[], &world);
    let theo = host.new_agent("Theo");
    let agents = host.get("/agents/snapshot")["agents"].clone();
    let theo_id = agents[0]["agent_id"].as_str().unwrap().to_string();
    // A call keeps its transcript where it has somebody to give work to.
    let mike = host.new_agent("Mike");
    let takes = json!({
        "user_call_default": "live", "user_call_opening": "Hei.",
        "live_tools": { "enabled": true, "stories": ["user_call"],
            "agents": [{ "session": mike, "name": "Mike", "role": "engineer" }],
            "save_transcript": true, "delegate": { "kind": "prompt" } },
    });
    live_profile(&place, "theo", &theo, takes);
    let (phone, _) = pair(&host, "Phone", "full");
    let token = json!({ "token": "a1".repeat(32), "supported_conversation_modes": [LIVE] });
    let left = host.ask_as(&phone, "POST", "/calls/ring/voip-token", Some(&token));
    assert_eq!(left.0, 200, "{}", left.1);

    let ways = [
        (HangsUp::OnItsSocket, true),
        (HangsUp::Beside, true),
        (HangsUp::IsLost, true),
        // The voice says nothing more, whatever it heard.
        (HangsUp::OnItsSocket, false),
    ];
    for (number, (way, says_more)) in ways.into_iter().enumerate() {
        let call = json!({ "agent": theo_id, "request_id": format!("call-{number}"),
            "client_nonce": format!("nonce-{number}") });
        let (status, called) = host.ask_as(&phone, "POST", "/calls/live", Some(&call));
        assert_eq!(status, 200, "{called}");
        let grant = called["live"].clone();
        let device = End::of_a_phone(live_socket(&host, &phone));
        device.says(&join_of(&grant));
        let upstream = voice.call(number);
        upstream.told_of("session.start", 1);
        let mut ready = named(&grant, "agent_live.client_ready");
        ready["audio"] = json!(true);
        ready["capture"] = json!(true);
        device.says(&ready);
        let opening = upstream.told_of("session.instructions.append", 1);
        upstream.says(&json!({ "type": "session.instructions.appended",
            "client_event_id": opening[0]["event_id"] }));
        device.told_of("agent_live.opening_admitted", 1);
        let sound = loud();
        device.says(&json!({ "type": "session.input_audio.append", "audio": sound }));
        let words = |text: &str| json!({ "type": "session.input_transcript.delta", "delta": text });
        wait_for("the user's sound at the voice", || {
            let heard = upstream.of_kind("session.input_audio.append");
            heard.iter().any(|said| said["audio"] == sound)
        });
        upstream.says(&words("Move the invented "));
        std::thread::sleep(Duration::from_millis(200));

        let began = Instant::now();
        let before = upstream.of_kind("session.input_audio.append").len();
        let close = json!({
            "call_id": grant["call_id"], "owner_nonce": grant["owner_nonce"],
            "attempt_id": grant["attempt_id"], "call_epoch": grant["call_epoch"],
            "reason": "user_hangup", "request_id": format!("close-{number}"),
        });
        let document = place
            .root
            .join("data/agent-live/transcripts")
            .join(format!("{}.json", grant["call_id"].as_str().unwrap()));
        std::thread::scope(|scope| {
            let beside = (way == HangsUp::Beside).then(|| {
                scope.spawn(|| {
                    let closed =
                        host.ask_as(&phone, "POST", "/calls/ring/live/close", Some(&close));
                    // Whoever is told that it is over can read what was said in it.
                    (closed, document.is_file())
                })
            });
            match way {
                HangsUp::OnItsSocket => device.says(&json!({ "type": "session.close" })),
                HangsUp::IsLost => device.leaves(),
                HangsUp::Beside => {}
            }
            // The voice is given silence to end the sentence with, and is not ended yet.
            upstream.told_of("session.input_audio.append", before + 3);
            assert!(upstream.of_kind("session.close").is_empty());
            assert!(device.of_kind("agent_live.closed").is_empty());
            if says_more {
                upstream.says(&json!({ "type": "session.output_audio.delta", "delta": loud() }));
                upstream.says(&json!({ "type": "session.output_transcript.delta",
                    "delta": "Of course" }));
                upstream.says(&json!({ "type": "session.delegation.created" }));
                upstream.says(&words("meeting to nine."));
            }
            if let Some(beside) = beside {
                let ((status, closed), kept) = beside.join().unwrap();
                assert_eq!(status, 200, "{closed}");
                assert!(kept, "the answer came before the words were kept");
            }
        });
        upstream.ends();
        wait_for("the transcript of the call", || document.is_file());
        // The phone waits five seconds for the word that its call is over.
        assert!(began.elapsed() < Duration::from_millis(4800));
        assert_eq!(upstream.of_kind("session.close").len(), 1);
        if way != HangsUp::IsLost {
            device.ends();
            let closed = device.of_kind("agent_live.closed");
            assert_eq!(closed.len(), 1);
            assert_eq!(closed[0]["reason"], "user_hangup");
            // Nobody hears the voice any more.
            assert!(device.of_kind("session.output_audio.delta").is_empty());
        }
        let saved: Value = serde_json::from_slice(&std::fs::read(&document).unwrap()).unwrap();
        let said = saved.to_string();
        assert_eq!(said.matches("Move the invented").count(), 1, "{said}");
        let more = usize::from(says_more);
        assert_eq!(said.matches("meeting to nine.").count(), more, "{said}");
        assert!(!said.contains("Of course"), "{said}");
    }
}
