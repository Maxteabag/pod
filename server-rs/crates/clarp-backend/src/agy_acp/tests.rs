use std::path::PathBuf;

use super::*;

fn spec(prompt: &str) -> TurnSpec {
    TurnSpec {
        agent_id: "a1".into(),
        session: "nova".into(),
        turn: 3,
        attempt: 1,
        trace_id: None,
        takeover: None,
        cwd: PathBuf::from("/work"),
        prompt: prompt.into(),
        backend_session: Some("conv-1".into()),
        new_session: None,
        model: Some("gemini-x".into()),
        effort: Some("HIGH".into()),
        identity: None,
        told: None,
    }
}

#[test]
fn a_turn_is_launched_through_the_driver_with_its_order_on_standard_input() {
    let launch = AgyAcp::with_program("/opt/agy").launch(&spec("look at /d/uploads/s/a.png"));
    assert_eq!(launch.program, "clarp-shim");
    assert_eq!(launch.args, [shared::DRIVER, "/opt/agy"]);
    assert_eq!(launch.before_stop, Some(("SIGUSR1", STOP_GRACE_MS)));
    let order = Order::from_json(&serde_json::from_slice(&launch.stdin).unwrap());
    assert_eq!(order.session, "conv-1");
    assert_eq!(order.cwd, "/work");
    assert_eq!(order.effort, "high");
    assert_eq!(order.attachments, ["/d/uploads/s/a.png"]);
    assert_eq!(
        order.headed, order.prompt,
        "no head without what the Host tells"
    );
    // A primed plain text turn also emits no `[voice-mode]` head and empty append.
    let mut primed_spec = spec("plain turn 2");
    primed_spec.told = Some(told::Turn {
        persona: "Nova".into(),
        include_guidance: false,
        include_whose: false,
        ..told::Turn::default()
    });
    let primed_order = super::order(&primed_spec);
    assert_eq!(primed_order.headed, "plain turn 2");
    assert!(primed_order.append.is_empty());
    // How to speak goes right before the words of a call, not into agy's instructions.
    primed_spec.told = Some(told::Turn {
        persona: "Nova".into(),
        spoken: Some(told::Sound::default()),
        call: Some("[Group call] You are Nova, on a voice call with the user.".into()),
        include_guidance: false,
        include_whose: false,
        ..told::Turn::default()
    });
    let spoken = super::order(&primed_spec);
    assert!(spoken.append.is_empty());
    assert!(
        spoken
            .headed
            .starts_with("[voice-mode] This reply is read aloud")
    );
    assert!(spoken.headed.contains("[Group call] You are Nova"));
    assert_eq!(told::unheaded(&spoken.headed), "plain turn 2");
    primed_spec.prompt = "/compact".into();
    let command = super::order(&primed_spec);
    assert_eq!(command.prompt, "/compact");
    assert!(!command.append.is_empty(), "a slash command stays one");
    assert!(AgyAcp::new().message_most().is_none());
    assert_eq!(AgyAcp::new().runs_through(), Some("agy"));
}

#[test]
fn attached_files_are_the_uploads_of_a_kind_that_goes_as_more_than_a_path() {
    let prompt = "see (/d/uploads/s/a.png), /d/uploads/s/b.PDF. and /d/uploads/s/c.txt \
                  /home/x/d.png `/d/uploads/s/e.mp3` /d/uploads/s/a.png /d/uploads/../f.png";
    assert_eq!(
        attached(prompt),
        [
            "/d/uploads/s/a.png",
            "/d/uploads/s/b.PDF",
            "/d/uploads/s/e.mp3"
        ]
    );
}

/// A janitor asks ACP in its own scratch home and without tool permission.
#[test]
fn an_isolated_question_uses_the_read_only_acp_driver() {
    let reading = Reading {
        instructions: "Keep the books.".to_string(),
        asked: "GOAL AS RECORDED: ...".to_string(),
        schema: r#"{"type":"object"}"#.to_string(),
        model: Some("gemini-4-hydrogen-low".to_string()),
        effort: None,
        read_dir: None,
    };
    let acp = AgyAcp::with_program("/opt/agy");
    let reads = acp.reads(&reading).unwrap();
    assert_eq!(reads.launch.program, "clarp-shim");
    assert_eq!(
        reads.launch.args,
        [shared::DRIVER, "/opt/agy", shared::READ_ONLY]
    );
    let order = Order::from_json(&serde_json::from_slice(&reads.launch.stdin).unwrap());
    assert_eq!(order.model, "gemini-4-hydrogen-low");
    assert!(order.session.is_empty());
    assert!(order.prompt.contains(&reading.schema));
    assert!(acp.own_home().is_some());
}

/// It acts as a turn does, and its conversation is kept in a profile of its own.
#[test]
fn a_question_it_may_act_on_uses_the_drivers_turn_in_a_profile_of_its_own() {
    let question = Question {
        prompt: "Look into it.".to_string(),
        model: Some("gemini-4-carbon-high".to_string()),
        effort: None,
    };
    let acting = AgyAcp::with_program("/opt/agy")
        .acts(&question, r#"{"type":"object"}"#)
        .unwrap();
    assert_eq!(acting.launch.args, [shared::DRIVER, "/opt/agy"]);
    let named = |name: &str, value: &str| (name.to_string(), value.to_string());
    assert_eq!(
        acting.launch.env,
        [
            named(shared::PROFILE_ENV, "{dir}/home/.gemini"),
            named(MANAGED, "1"),
        ]
    );
    let order = Order::from_json(&serde_json::from_slice(&acting.launch.stdin).unwrap());
    assert!(order.session.is_empty());
    assert!(order.prompt.starts_with("Look into it."));
    assert!(order.prompt.ends_with(r#"{"type":"object"}"#));
    let profile = acting.profile.unwrap();
    assert!(profile.linked.contains(&".gemini/config"));
    let kept = [profile.linked, profile.copied].concat();
    assert!(!kept.iter().any(|path| path.contains("conversations")));
}

#[test]
fn a_reading_that_goes_on_uses_a_read_only_driver_that_stays() {
    let reading = Reading {
        instructions: "Keep the books.".to_string(),
        schema: r#"{"type":"object"}"#.to_string(),
        model: Some("gemini-4-hydrogen-low".to_string()),
        ..Reading::default()
    };
    let acp = AgyAcp::with_program("/opt/agy");
    let (once, on) = (
        acp.reads(&reading).unwrap(),
        acp.reads_on(&reading).unwrap(),
    );
    assert_eq!(
        (&on.launch.args, &on.keeps),
        (&once.launch.args, &once.keeps)
    );
    let order = Order::from_json(&serde_json::from_slice(&on.launch.stdin).unwrap());
    assert!(order.stays && order.prompt.is_empty());
    assert_eq!(order.model, "gemini-4-hydrogen-low");
    assert!(order.append.contains("Keep the books.") && order.append.contains(&reading.schema));

    // The driver sends a message once by its id, so no two have the same.
    let id = |message: &[u8]| -> String {
        let line: Value = serde_json::from_slice(message).unwrap();
        shared::steer::steered(&line).unwrap().0
    };
    assert_ne!(id(&acp.next_message("a")), id(&acp.next_message("a")));
    let settled = |failed| shared::steer::settled_line(failed, "{\"wake\":true}", &[]).to_string();
    assert_eq!(
        acp.next_answer(&settled(false)),
        Some(Ok("{\"wake\":true}".to_string()))
    );
    assert!(matches!(acp.next_answer(&settled(true)), Some(Err(_))));
    let refused = r#"{"type":"steer_refused","uuid":"reading-0","reason":"empty_answer"}"#;
    assert!(matches!(acp.next_answer(refused), Some(Err(_))));
    assert_eq!(acp.next_answer(r#"{"clarp":"steer","sent":true}"#), None);
}

/// Antigravity leaves out the end of a message that is too long, which is where the user's new
/// message stands after the record of the conversation.
#[test]
fn a_record_too_long_to_pass_on_gives_up_its_oldest_messages_and_never_the_new_one() {
    let record = |messages: usize| {
        let said: Vec<(bool, String)> = (0..messages)
            .map(|n| (n % 2 == 0, format!("m{n}: {}", "ø".repeat(5_000))))
            .collect();
        let said: Vec<(bool, &str)> = said.iter().map(|(by, text)| (*by, text.as_str())).collect();
        let head = Some("[Clarp: the summary of what is older]");
        let opening = told::carried_opening("Antigravity", "Codex", head, &said, usize::MAX);
        told::opened(opening.as_deref(), "The new message")
    };
    let long = record(40);
    assert!(long.len() > 390_000);
    let sent = order(&spec(&long));
    for text in [&sent.prompt, &sent.headed] {
        assert!(text.len() <= fits::PASSED_ON, "{}", text.len());
        assert!(
            text.len() > fits::PASSED_ON - 10_200,
            "no more than it must"
        );
        assert!(text.ends_with("The new message") && text.contains("m39: "));
        assert!(text.contains("the summary of what is older") && !text.contains("m0: "));
        assert!(text.contains("Older messages are left out here"));
        assert_eq!(told::without_restored(text), "The new message");
    }
    let fits = record(18);
    assert_eq!(
        order(&spec(&fits)).prompt,
        fits,
        "one that fits is as it was"
    );
    let own = "x".repeat(300_000);
    assert_eq!(
        order(&spec(&own)).prompt,
        own,
        "the user's own words are not cut"
    );
}

/// Antigravity's instructions hold who the agent is. An addition takes the place of the one
/// before it, so it is all of what stands, or none.
#[test]
fn an_addition_to_the_instructions_says_who_the_agent_is_and_all_that_stands() {
    let mut spec = spec("Hello.");
    spec.identity = Some("You are Nova. Nova speaks in rhyme.".into());
    let all = standing(spec.identity.as_deref(), "Nova", "nova");
    assert!(all.starts_with("You are Nova. Nova speaks in rhyme.\n\n"));
    assert!(all.contains("You are running inside Pod."));
    assert!(all.contains("This turn belongs to Nova (Pod session nova)."));
    let primed = told::Turn {
        persona: "Nova".into(),
        include_guidance: false,
        include_whose: false,
        ..told::Turn::default()
    };

    // The first turn of a conversation.
    spec.backend_session = None;
    spec.told = Some(told::Turn {
        persona: "Nova".into(),
        who: spec.identity.clone(),
        ..told::Turn::default()
    });
    let first = super::order(&spec);
    assert_eq!(
        (first.append.as_str(), first.prompt.as_str()),
        (&*all, "Hello.")
    );
    // One that takes no addition is told before the words.
    assert!(first.headed.contains("Nova speaks in rhyme."));
    assert_eq!(told::unheaded(&first.headed), "Hello.");

    // A turn that has nothing new to say adds nothing: the conversation keeps what it has.
    spec.backend_session = Some("conv-1".into());
    spec.told = Some(primed.clone());
    let next = super::order(&spec);
    assert_eq!((next.append.as_str(), next.headed.as_str()), ("", "Hello."));

    // The way of speaking changed, or the name: everything that stands is said again.
    for (who, whose) in [(Some(told::who_now("new")), false), (None, true)] {
        spec.told = Some(told::Turn {
            who,
            include_whose: whose,
            ..primed.clone()
        });
        assert_eq!(super::order(&spec).append, all);
    }

    // Read aloud as well: how to speak stays with the words, and out of the instructions.
    spec.told = Some(told::Turn {
        who: Some(told::who_now("You are Nova. Nova speaks in rhyme.")),
        spoken: Some(told::Sound::default()),
        ..primed.clone()
    });
    let aloud = super::order(&spec);
    assert_eq!(aloud.append, all);
    assert!(aloud.prompt.contains("This reply is read aloud"));
    assert!(!aloud.prompt.contains("Nova speaks in rhyme."));
    assert!(aloud.headed.contains("Nova speaks in rhyme."));
    for text in [&aloud.prompt, &aloud.headed] {
        assert_eq!(told::unheaded(text), "Hello.");
    }

    // A slash command stays one, and what it adds does not lose who the agent is.
    spec.prompt = "/compact".into();
    let command = super::order(&spec);
    assert_eq!(command.prompt, "/compact");
    assert!(command.append.starts_with(&all));
}
