//! A send from a fluid call (feature `fluid_call_mode`, Host contract 310): its tool is told
//! what the user heard; a turn that runs is stopped for it at once; the chat shows the user's
//! words alone; the answer is spoken whatever the send says; and the voice timeline keeps it.

use super::*;

#[test]
fn a_fluid_call_tells_the_tool_what_was_heard_and_is_always_spoken() {
    let place = Place::new("fluid-call");
    let claude = place.root.join("claude");
    // One that is asked to ponder says nothing for a minute, as a model that thinks.
    let begins = "if not text.startswith(\"hold\"):";
    let ponders = "if text.rstrip().endswith(\"ponder\"):\n    import time\n    time.sleep(60)\n";
    let stand_in = spoken_when_asked::CLAUDE.replace(begins, &format!("{ponders}{begins}"));
    assert!(stand_in.contains("time.sleep"));
    program(&claude, &stand_in);
    let voice = cartesia_stand_in(vec![23; 2000]);
    let owners = place.root.join("synthetic-voice.toml");
    std::fs::write(
        &owners,
        "[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='fixture'\n",
    )
    .unwrap();
    let host = place.start_in(
        "",
        &["--speech-keys", owners.to_str().unwrap()],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CARTESIA_ENDPOINT", voice.address.as_str()),
        ],
    );
    let made = host.post(
        "/agents",
        json!({ "name": "Fluid Fixture", "backend": "claude", "voice_id": "{\"cartesia\":\"fixture\"}" }),
    );
    let session = made["session"].as_str().unwrap();
    let heard = host.listen();
    let clip_of = |trace: &Value| {
        let heard = heard.lock().unwrap();
        let mine = |event: &&Value| event["type"] == "audio" && event["trace_id"] == *trace;
        heard.iter().find(mine)?["clip_id"].as_u64()
    };
    // Everything the tool was handed with the newest message.
    let handed = || {
        let kept = std::fs::read_to_string(place.root.join("handed")).unwrap_or_default();
        let last = kept.lines().last().unwrap_or("[]");
        let texts: Vec<String> = serde_json::from_str(last).unwrap();
        texts.join("\n")
    };
    let answered = |id: &str| {
        let mine = format!("u-{id}");
        wait_for(&format!("the answer to {id}"), || {
            let rows = host.turns(session);
            let at = rows.iter().position(|row| row["id"] == mine);
            at.is_some_and(|at| rows[at + 1..].iter().any(|row| row["role"] == "assistant"))
                && host.state(session) == "done"
        });
    };
    let spoken = |words: &str| {
        let said = |asked: &Value| asked["transcript"].as_str().map(str::to_owned);
        voice
            .asked()
            .iter()
            .filter_map(said)
            .any(|said| said.contains(words))
    };
    let fluid = |text: &str, id: &str, clips: Value| {
        json!({ "session": session, "text": text, "client_msg_id": id, "call_mode": "fluid",
            "heard_playback": clips, "synthesize_audio": false })
    };

    let first = host.send_aloud(session, "<speak>Alpha bravo charlie delta.</speak>", "f1");
    answered("f1");
    assert!(!handed().contains("Fluid voice mode"), "{}", handed());
    wait_for("the first clip", || clip_of(&first["trace_id"]).is_some());
    let clip = clip_of(&first["trace_id"]).unwrap();

    let cut = json!([{ "clip_id": clip.to_string(), "played_ms": 3000, "duration_ms": 6000,
        "completed": false, "interrupted_at_ms": now_ms() }]);
    let words = "<speak>Go on from there.</speak>";
    let second = host.post("/send", fluid(words, "f2", cut));
    answered("f2");
    let told = handed();
    assert!(told.contains("You are in Fluid voice mode"), "{told}");
    assert!(
        told.contains("Interrupted by the user at 3.0s / 6.0s"),
        "{told}"
    );
    assert!(
        told.contains("\"Alpha bravo\" | Not heard: \"charlie delta.\""),
        "{told}"
    );
    // It is the tool's alone: the chat keeps what the user said.
    let rows = host.turns(session);
    let mine = rows.iter().find(|row| row["id"] == "u-f2").unwrap();
    assert_eq!(mine["text"], words);
    wait_for("the answer aloud", || spoken("Go on from there."));

    // The voice timeline keeps what the tool was told, with the turn's trace.
    let trace = second["trace_id"].as_str().unwrap();
    let kept = |event: &str| {
        host.get(&format!("/voice-events?trace_id={trace}&event={event}"))["events"].clone()
    };
    let clips = kept("fluid_clip");
    assert_eq!(clips.as_array().unwrap().len(), 1, "{clips}");
    assert_eq!(clips[0]["text"], "Alpha bravo charlie delta.");
    assert_eq!(clips[0]["detail"]["clip_id"], clip);
    assert_eq!(clips[0]["detail"]["played_ms"], 3000);
    assert_eq!(kept("fluid_turn")[0]["text"], words);

    // The phone says when the answer begins to play: how long the user waited for it.
    wait_for("the answer's clip", || {
        clip_of(&second["trace_id"]).is_some()
    });
    let answer = clip_of(&second["trace_id"]).unwrap();
    host.post(
        "/clips/ack",
        json!({ "clip_id": answer.to_string(), "status": "play-start" }),
    );

    // Said while the agent works, it stops that turn at once, whatever the owner's setting is,
    // and the tool is told so.
    host.post("/send-settings", json!({ "while_busy": "after_turn" }));
    host.send_aloud(session, "hold", "f3");
    wait_for("the tool to run", || host.state(session) == "tool");
    let part = json!([{ "clip_id": answer.to_string(), "played_ms": 1500, "duration_ms": 2000,
        "completed": false }]);
    let over = fluid("<speak>Said over it.</speak>", "f4", part);
    let took = host.post("/send", over);
    assert_eq!(took["while_busy"], "take_over", "{took}");
    answered("f4");
    let told = handed();
    assert!(told.contains("Said over it."), "{told}");
    assert!(told.contains("You are in Fluid voice mode"), "{told}");
    assert!(told.contains("You were still at work"), "{told}");
    assert!(told.contains("passed from their words reaching you to your first sound"));
    assert!(told.contains("they then heard 1.5s of you"), "{told}");
    // The tool had begun on the words before: it has them already.
    assert!(!told.contains("had not begun to answer"), "{told}");
    wait_for("the answer aloud", || spoken("Said over it."));
    let trace = took["trace_id"].as_str().unwrap();
    let turn = host.get(&format!("/voice-events?trace_id={trace}&event=fluid_turn"));
    let detail = &turn["events"][0]["detail"];
    assert_eq!(detail["while_busy"], "take_over");
    assert_eq!(detail["waited"]["heard"]["listened_ms"], 1500, "{detail}");

    // Words said over a turn that only thought so far bring its words along, however many
    // times that happens; and the same send again stops nothing.
    host.post("/send", fluid("Check the build, ponder", "f5", json!([])));
    wait_for("the first thought", || handed().contains("Check the build"));
    let second = fluid("And the tests, ponder", "f6", json!([]));
    let took = host.post("/send", second.clone());
    assert_eq!(took["while_busy"], "take_over", "{took}");
    wait_for("the second thought", || handed().contains("And the tests"));
    host.post("/send", second);
    let last = fluid("<speak>Only the tests.</speak>", "f7", json!([]));
    let took = host.post("/send", last);
    assert_eq!(took["while_busy"], "take_over", "it still ran: {took}");
    answered("f7");
    let told = handed();
    let at = |words: &str| {
        told.find(words)
            .unwrap_or_else(|| panic!("{words}: {told}"))
    };
    assert!(at("had not begun to answer") < at("Check the build"));
    assert!(at("Check the build") < at("And the tests"));
    assert!(at("And the tests") < at("Only the tests."));
    // No answer since has begun to play, however often the user spoke.
    assert!(at("Nothing you said since has begun to play") < at("Only the tests."));
    let rows = host.turns(session);
    for id in ["u-f5", "u-f6", "u-f7"] {
        assert_eq!(rows.iter().filter(|row| row["id"] == id).count(), 1, "{id}");
    }

    let mut unknown = fluid("Hello.", "f8", json!([]));
    unknown["call_mode"] = json!("walkie");
    let (status, _) = host.ask_as("", "POST", "/send", Some(&unknown));
    assert_eq!(status, 400);
}

// Only the model is scripted. The Host must execute the reads, start a second
// process for the child and keep the result out of the speaker's conversation.
fn research(place: &Place) -> (Host, String, String) {
    let repo = place.root.join("work");
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join("fact"), "saffron-739").unwrap();
    git_in(&repo, &["add", "fact"]);
    git_in(&repo, &["commit", "-qm", "fact"]);
    let cli = place.root.join("claude");
    let fake = r#"
if "--tools" in sys.argv:
    import os, time
    assert sys.argv[sys.argv.index("--tools")+1] == ""
    assert "--strict-mcp-config" in sys.argv
    assert not any(k.endswith("_API_KEY") or k in ("CLARP_FORK","POD_FORK","ANTHROPIC_AUTH_TOKEN") for k in os.environ)
    ask = json.load(sys.stdin)
    if ask["task"]:
        (root/"started").touch()
        while not (root/"release").exists():
            time.sleep(.02)
        reply = {"reads":["fact"]} if not ask["results"] else {"notes":"child finished"}
    elif not ask["results"]:
        reply = {"reads":["fact"], "delegate":"verify fact"}
    else:
        reply = {"draft":"preliminary", "notes":"verified"}
    print(json.dumps({"result":json.dumps(reply)}))
    sys.exit(0)
"#;
    program(
        &cli,
        &spoken_when_asked::CLAUDE
            .replace(
                "answer(first, text, first)",
                "answer(first, 'spoken answer', first)",
            )
            .replace("replay =", &format!("{fake}\nreplay =")),
    );
    let creds = place.root.join(".credentials.json");
    std::fs::write(
        creds,
        r#"{"claudeAiOauth":{"subscriptionType":"max","accessToken":"test"}}"#,
    )
    .unwrap();
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", cli.to_str().unwrap()),
            ("CLAUDE_CONFIG_DIR", place.root.to_str().unwrap()),
            ("OPENAI_API_KEY", "canary"),
            ("ANTHROPIC_API_KEY", "canary"),
        ],
    );
    let agent = host.post(
        "/agents",
        json!({"name":"Speaker","backend":"claude","cwd":repo}),
    );
    let session = agent["session"].as_str().unwrap().to_owned();
    let call = host.post(
        "/fluid-call-thinker/sessions",
        json!({"session":session,"call_epoch":"epoch1"}),
    );
    let id = call["id"].as_str().unwrap().to_owned();
    host.post(
        &format!("/fluid-call-thinker/sessions/{id}/partials"),
        json!({"utterance_nonce":"n","revision":1,"unsettled":"Check fact"}),
    );
    wait_for("child started", || place.root.join("started").exists());
    (host, session, id)
}

#[test]
fn thinker_leaves_speaker_idle_and_fences_hangup() {
    let place = Place::new("thinker-idle");
    let (host, session, id) = research(&place);
    let path = format!("/fluid-call-thinker/sessions/{id}");
    wait_for("tool receipt", || {
        host.get(&path)["receipts"]
            .to_string()
            .contains("saffron-739")
    });
    let row = &host.get("/agents/snapshot")["agents"][0];
    assert_eq!(row["busy"], false);
    assert_eq!(row["queued_turn_count"], 0);
    assert!(host.turns(&session).is_empty());
    assert!(!place.root.join("handed").exists());
    assert!(
        host.get("/voice-events?event=fluid_turn")["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    host.post(&format!("{path}/end"), json!({}));
    std::fs::write(place.root.join("release"), "").unwrap();
    assert_eq!(host.ask("GET", &path, None).0, 404);
    assert!(host.turns(&session).is_empty());
}

#[test]
fn thinker_child_and_detached_job_survive_takeover() {
    let place = Place::new("thinker-takeover");
    let (host, session, id) = research(&place);
    let path = format!("/fluid-call-thinker/sessions/{id}");
    wait_for("draft", || host.get(&path)["draft"] == "preliminary");
    let child = host.get(&path)["pending"][0].as_str().unwrap().to_owned();
    host.send_aloud(&session, "hold", "old");
    wait_for("busy speaker", || host.state(&session) == "tool");
    let mut worker = place.command("sleep").arg("60").spawn().unwrap();
    let run = |args: &[&str]| tool(&host, &place.root, Some(worker.id()), args);
    let (code, handle, _) = run(&[
        "clarp-agent-bg",
        &session,
        "job-upsert",
        "independent",
        "build",
        "Independent",
    ]);
    assert_eq!(code, 0);
    let sent = host.post("/send",json!({"session":session,"text":"Tell me","client_msg_id":"new","call_mode":"fluid","fluid_thinker_id":id,"utterance_nonce":"n"}));
    assert_eq!(sent["while_busy"], "take_over");
    wait_for("answer before child release", || {
        host.state(&session) == "done" && host.turns(&session).iter().any(|r| r["id"] == "u-new")
    });
    let handed = std::fs::read_to_string(place.root.join("handed")).unwrap();
    for part in ["Pre-Research Brief", "saffron-739", "preliminary", &child] {
        assert!(handed.contains(part), "{handed}");
    }
    assert!(
        !json!(host.turns(&session))
            .to_string()
            .contains("saffron-739")
    );
    assert_eq!(
        run(&["clarp-agent-bg", &session, "job-heartbeat", handle.trim()]).0,
        0
    );
    assert_eq!(
        run(&["clarp-agent-bg", &session, "job-finish", handle.trim()]).0,
        0
    );
    worker.kill().unwrap();
    worker.wait().unwrap();
    std::fs::write(place.root.join("release"), "").unwrap();
    wait_for("same child finishes", || {
        host.get(&path)["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| {
                r["id"] == child && r["status"] == "completed" && r["result"] == "child finished"
            })
    });
    host.post("/send",json!({"session":session,"text":"Again","client_msg_id":"again","call_mode":"fluid","fluid_thinker_id":id,"utterance_nonce":"n"}));
    wait_for("again", || {
        host.turns(&session).iter().any(|r| r["id"] == "u-again") && host.state(&session) == "done"
    });
    assert_eq!(
        std::fs::read_to_string(place.root.join("handed"))
            .unwrap()
            .matches("Pre-Research Brief")
            .count(),
        1
    );
}
