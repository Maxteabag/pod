use super::verdict::Dispatch;
use super::*;

#[test]
fn schema_meets_openai_strict_mode_requirements() {
    let schema: Value = serde_json::from_str(DELEGATOR_SCHEMA).unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    let props = schema["properties"].as_object().unwrap();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for key in props.keys() {
        assert!(required.contains(&key.as_str()), "missing required {key}");
    }
    assert_eq!(
        props["action"]["enum"],
        json!(["route", "clarify", "ignore"])
    );
    let item = &props["dispatches"]["items"];
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["session", "text", "reason"]));
    for key in item["properties"].as_object().unwrap().keys() {
        assert!(item["required"].as_array().unwrap().contains(&json!(key)));
    }
}

#[test]
fn the_delegator_is_told_to_split_only_distinct_intents_for_different_agents() {
    for said in [
        "one dispatch",
        "Do not over-split",
        "never send the same agent two",
    ] {
        assert!(DELEGATOR_INSTRUCTIONS.contains(said), "{said}");
    }
}

fn part(target: &str, text: &str, reason: &str) -> Dispatch {
    Dispatch {
        target_session: target.to_string(),
        text: text.to_string(),
        reason: reason.to_string(),
    }
}

#[test]
fn parse_verdict_reads_every_dispatch_the_model_gave() {
    let raw = r#"{"action":"route","reason":"three intents","clarify_question":null,"dispatches":[
        {"session":"shakespeare","text":"Novel idea: a lighthouse keeper.","reason":"writing"},
        {"session":"neon-fixer","text":"The send button is broken.","reason":"bug"},
        {"session":"","text":"lost","reason":"no session"},
        {"target_session":"dan","message":"Book the ACME review.","reason":"work"}]}"#;
    assert_eq!(
        parse_verdict(raw).unwrap(),
        Verdict::Route {
            dispatches: vec![
                part("shakespeare", "Novel idea: a lighthouse keeper.", "writing"),
                part("neon-fixer", "The send button is broken.", "bug"),
                part("dan", "Book the ACME review.", "work"),
            ],
            reason: "three intents".to_string(),
        }
    );
    // A route that names no agent at all is a question to the user.
    let none = r#"{"action":"route","dispatches":[],"reason":"","clarify_question":null}"#;
    assert!(matches!(
        parse_verdict(none).unwrap(),
        Verdict::Clarify { .. }
    ));
}

#[test]
fn a_message_for_one_agent_is_sent_whole_and_word_for_word() {
    let whole = "Fix the login bug, then add a test, then tell me when it's merged.";
    let roster = ["neon-fixer", "shakespeare"];
    // The model's own words are not what is sent where one agent gets the message.
    let one = vec![part("neon-fixer", "Fix the login bug.", "bug")];
    let placed = decided::place(one, &roster, whole);
    assert_eq!(placed.sends, vec![part("neon-fixer", whole, "bug")]);
    assert!(placed.unplaced.is_empty());
    // Nor where the model split one agent's request into steps: they are one message.
    let steps = vec![
        part("neon-fixer", "Fix the login bug", "bug"),
        part("neon-fixer", "add a test", "test"),
    ];
    let placed = decided::place(steps, &roster, whole);
    assert_eq!(placed.sends, vec![part("neon-fixer", whole, "bug; test")]);
}

#[test]
fn distinct_intents_go_each_to_its_agent_with_its_own_part() {
    let whole = "Shakespeare, a lighthouse keeper novel. Neon, the send button is broken. \
                 Also Shakespeare, make her blind.";
    let roster = ["shakespeare", "neon-fixer", "dan"];
    let parts = vec![
        part("shakespeare", "A novel about a lighthouse keeper.", "idea"),
        part("neon-fixer", "The send button is broken.", "bug"),
        part("shakespeare", "Make the keeper blind.", "idea"),
        part("shakespeare", "A novel about a lighthouse keeper.", "idea"),
    ];
    let placed = decided::place(parts, &roster, whole);
    assert_eq!(
        placed.sends,
        vec![
            part(
                "shakespeare",
                "A novel about a lighthouse keeper.\n\nMake the keeper blind.",
                "idea"
            ),
            part("neon-fixer", "The send button is broken.", "bug"),
        ]
    );
    // A part without words of its own is the whole message.
    let bare = vec![
        part("shakespeare", "", "idea"),
        part("dan", "Book it.", "work"),
    ];
    let placed = decided::place(bare, &roster, whole);
    assert_eq!(placed.sends[0].text, whole);
    assert_eq!(placed.sends[1].text, "Book it.");
}

#[test]
fn an_agent_that_is_not_there_costs_the_others_nothing() {
    let whole = "Neon, fix the bug. Ghost, write a poem.";
    let roster = ["neon-fixer", "shakespeare"];
    let parts = vec![
        part("neon-fixer", "Fix the bug.", "bug"),
        part("ghost", "Write a poem.", "poem"),
    ];
    let placed = decided::place(parts, &roster, whole);
    // The agent that is there is sent its own part only, not the one meant for nobody here.
    assert_eq!(
        placed.sends,
        vec![part("neon-fixer", "Fix the bug.", "bug")]
    );
    assert_eq!(
        placed.unplaced,
        vec![part("ghost", "Write a poem.", "poem")]
    );

    let nobody = vec![part("ghost", "", "named"), part("spook", "", "named")];
    let placed = decided::place(nobody, &roster, whole);
    assert!(placed.sends.is_empty());
    assert_eq!(
        decided::unavailable(&placed.unplaced, "named"),
        "model selected unavailable sessions 'ghost', 'spook': named"
    );
    assert_eq!(
        decided::unavailable(&placed.unplaced[..1], "named"),
        "model selected unavailable session 'ghost': named"
    );
}

#[test]
fn the_host_falls_back_to_no_weak_model_and_uses_the_one_the_owner_chose() {
    for weak in [
        "gemini-3.8-flash",
        "gemini-2.5-flash-lite",
        "gpt-4o-mini",
        "gpt-5-nano",
        "claude-3-5-haiku",
    ] {
        assert!(is_non_frontier_model(weak), "should reject {weak}");
    }
    for frontier in [
        "gemini-4-neon",
        "gpt-6.3-astra",
        "claude-opus-4-6",
        "gpt-5.4",
        "",
    ] {
        assert!(!is_non_frontier_model(frontier), "should accept {frontier}");
    }

    let settings = rules::Settings {
        enabled: true,
        provider: "codex".to_string(),
        model: "gemini-3.8-flash-low".to_string(),
        effort: "low".to_string(),
        ..rules::Settings::default()
    };
    let defaults = JanitorDefaults {
        backend: "codex".to_string(),
        model: "gpt-6.3-astra".to_string(),
        effort: "low".to_string(),
    };
    let resolved = resolve_frontier_runtime(&settings, &defaults).unwrap();
    assert_eq!(resolved.backend, "codex");
    assert_eq!(resolved.model.as_deref(), Some("gemini-3.8-flash-low"));

    // With no choice of its own it asks the Fast tier, whichever model that is.
    let fast = JanitorDefaults {
        backend: "agy-acp".to_string(),
        model: "gemini-3.8-flash".to_string(),
        effort: String::new(),
    };
    let resolved = resolve_frontier_runtime(&rules::Settings::default(), &fast).unwrap();
    assert_eq!(resolved.backend, "agy-acp");
    assert_eq!(resolved.model.as_deref(), Some("gemini-3.8-flash"));
}

#[test]
fn parse_verdict_handles_canonical_and_legacy_shapes() {
    assert_eq!(
        parse_verdict(
            r#"{"action":"route","target_session":"agy-fae0","reason":"Shakespeare voice","clarify_question":null}"#
        )
        .unwrap(),
        Verdict::Route {
            dispatches: vec![part("agy-fae0", "", "Shakespeare voice")],
            reason: "Shakespeare voice".to_string(),
        }
    );
    assert_eq!(
        parse_verdict(
            r#"{"action":"clarify","target_session":null,"reason":"ambiguous","clarify_question":"Which project?"}"#
        )
        .unwrap(),
        Verdict::Clarify {
            clarify_question: "Which project?".to_string(),
            reason: "ambiguous".to_string(),
        }
    );
    assert_eq!(
        parse_verdict(
            r#"{"action":"ignore","target_session":null,"reason":"filler noise","clarify_question":null}"#
        )
        .unwrap(),
        Verdict::Ignore {
            reason: "filler noise".to_string(),
        }
    );
    // Legacy fixture shape used by intentions_feature.rs
    assert_eq!(
        parse_verdict(
            r#"{"kind":"clarify","confidence":0.99,"reason":"No owner","spoken_text":"Who?"}"#
        )
        .unwrap(),
        Verdict::Clarify {
            clarify_question: "Who?".to_string(),
            reason: "No owner".to_string(),
        }
    );
    assert!(parse_verdict("not json").is_err());
}

/// Only the agents that were last active were shown to the model, and it was not told of the
/// others: a message to one of those by its name went to another, or came back as a question.
#[tokio::test]
async fn the_model_is_shown_every_agent_and_told_whose_messages_were_not_read() {
    let place = crate::unkept::at_the_port::place("router-roster");
    let app = place.app().await;
    let few = build_reading("Hi", "", &[], &frontier());
    assert!(!few.asked.contains("about_agents"));

    let mut sessions = Vec::new();
    for at in 0..AGENTS_WITH_MESSAGES + 2 {
        let asked = clarp_protocol::requests::CreateAgentRequest {
            name: format!("Worker {at}"),
            backend: Some("scripted".into()),
            ..Default::default()
        };
        let made = app.fleet.create(asked).await.unwrap().unwrap();
        sessions.push(made.session.clone());
    }
    let roster = build_roster(&app, "", None).await;
    assert_eq!(roster.len(), sessions.len());
    let shown = build_reading("Tell worker 0 to go on", "", &roster, &frontier()).asked;
    for session in &sessions {
        assert!(shown.contains(&format!("\"{session}\"")), "{session}");
    }
    assert!(shown.contains("about_agents"));
}

fn frontier() -> FrontierRuntime {
    FrontierRuntime {
        backend: "scripted".into(),
        model: None,
        effort: None,
    }
}

#[test]
fn portable_delegation_needs_a_supported_reader_instead_of_an_absent_fallback() {
    for backend in ["muse", "grok"] {
        let defaults = JanitorDefaults {
            backend: backend.into(),
            ..Default::default()
        };
        let chosen = resolve_frontier_runtime(&rules::Settings::default(), &defaults);
        assert!(
            chosen.is_err(),
            "a chat-only fallback must not be replaced by an unverified tool"
        );
    }
}

#[test]
fn portable_delegator_respects_the_antigravity_id_sent_by_phones() {
    let chosen = rules::Settings {
        provider: "agy-acp".into(),
        model: "selected-model".into(),
        ..Default::default()
    };
    let defaults = JanitorDefaults {
        backend: "codex".into(),
        model: "other-model".into(),
        ..Default::default()
    };
    let runtime = resolve_frontier_runtime(&chosen, &defaults).unwrap();
    assert_eq!(runtime.backend, "agy-acp");
    assert_eq!(runtime.model.as_deref(), Some("selected-model"));
}
