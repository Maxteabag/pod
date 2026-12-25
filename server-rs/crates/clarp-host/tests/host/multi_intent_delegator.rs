use super::*;

/// A dispatch as the model writes it.
fn to(session: &str, text: &str, reason: &str) -> Value {
    json!({ "session": session, "text": text, "reason": reason })
}

fn route(reason: &str, dispatches: Vec<Value>) -> Value {
    json!({ "action": "route", "dispatches": dispatches, "reason": reason, "clarify_question": null })
}

#[test]
fn a_dictated_message_with_intents_for_several_agents_reaches_each_of_them() {
    let place = Place::new("multi-intent");
    let one = "Fix the login bug, then add a test for it";
    let three = "Shakespeare: a novel about a lighthouse keeper. Neon: the send button is \
                 broken. Dan: book the ECIT review for Monday.";
    let same = "Neon, the send button is broken, and the badge count is wrong too";
    let ghost = "Neon, the badge is stale. Ghost, write me a poem.";
    let rules = json!([
        [
            one,
            route("one request", vec![to("neon", "Fix the login bug", "bug")])
        ],
        [
            three,
            route(
                "three intents",
                vec![
                    to(
                        "shakespeare",
                        "A novel about a lighthouse keeper.",
                        "novel idea"
                    ),
                    to("neon", "The send button is broken.", "bug"),
                    to("dan", "Book the ECIT review for Monday.", "ECIT task"),
                ]
            )
        ],
        [
            same,
            route(
                "two bugs",
                vec![
                    to("neon", "The send button is broken.", "bug"),
                    to("neon", "The badge count is wrong.", "bug"),
                ]
            )
        ],
        [
            ghost,
            route(
                "two intents",
                vec![
                    to("neon", "The badge is stale.", "bug"),
                    to("ghost", "Write me a poem.", "poem"),
                ]
            )
        ],
    ]);
    let (codex, claude, asked) = routing_model(&place, &rules);
    let world = [
        ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let mike = host.new_agent("Mike");
    let shakespeare = host.new_agent("Shakespeare");
    let neon = host.new_agent("Neon");
    let dan = host.new_agent("Dan");
    let (status, on) = host.ask(
        "POST",
        "/orchestrator/settings",
        Some(&json!({ "enabled": true, "fallback_only": false })),
    );
    assert_eq!(status, 200, "{on}");

    let dictate = |text: &str, id: &str| {
        let message =
            json!({ "session": mike, "text": text, "hands_free": true, "client_msg_id": id });
        let (status, sent) = host.ask("POST", "/send", Some(&message));
        assert_eq!(
            (status, &sent["orchestrator"]["action"]),
            (200, &json!("route")),
            "{sent}"
        );
        sent
    };
    let told = |session: &str| -> Vec<String> {
        let rows = host.conversation(session).into_iter();
        rows.filter(|(role, _)| role == "user")
            .map(|(_, text)| text)
            .collect()
    };
    let answered = |session: &str, text: &str| {
        wait_for("the agent's answer", || {
            host.conversation(session)
                .contains(&said("assistant", text))
        });
    };
    let targets = |sent: &Value| -> Vec<Value> {
        let all = sent["orchestrator"]["decision"]["dispatches"]
            .as_array()
            .unwrap();
        all.iter()
            .map(|part| part["target_session"].clone())
            .collect()
    };

    // 1. One request with several steps is one message to one agent, sent word for word.
    let sent = dictate(one, "m-1");
    assert_eq!(sent["session"], json!(neon), "{sent}");
    assert_eq!(targets(&sent), [json!(neon)]);
    answered(&neon, one);
    assert_eq!(told(&neon), [one]);

    // 2. Three intents for three agents: each is sent its own part, the first is the session
    // the answer names and the open one, and the decision says who got what.
    let sent = dictate(three, "m-2");
    assert_eq!(
        (&sent["session"], &sent["dispatch"]),
        (&json!(shakespeare), &json!("scripted")),
        "{sent}"
    );
    assert_eq!(
        targets(&sent),
        [json!(shakespeare), json!(neon), json!(dan)]
    );
    let parts = sent["orchestrator"]["decision"]["dispatches"]
        .as_array()
        .unwrap();
    assert!(parts.iter().all(|part| part["ok"] == json!(true)), "{sent}");
    assert_eq!(parts[2]["text"], "Book the ECIT review for Monday.");
    answered(&shakespeare, "A novel about a lighthouse keeper.");
    answered(&neon, "The send button is broken.");
    answered(&dan, "Book the ECIT review for Monday.");
    assert_eq!(told(&shakespeare), ["A novel about a lighthouse keeper."]);
    assert_eq!(told(&dan), ["Book the ECIT review for Monday."]);
    assert!(told(&mike).is_empty());
    let snapshot = host.get("/agents/snapshot");
    let agents = snapshot["agents"].as_array().unwrap();
    let open = agents
        .iter()
        .find(|agent| agent["session"] == json!(shakespeare))
        .unwrap();
    assert_eq!(snapshot["focus"], open["agent_id"]);
    // The same message sent again is not taken twice by anybody.
    let again = dictate(three, "m-2");
    assert_eq!(again["session"], json!(shakespeare), "{again}");
    assert_eq!(told(&dan).len(), 1);
    assert_eq!(told(&shakespeare).len(), 1);

    // 3. Two points for one agent are one message to it, the whole of what was said.
    let sent = dictate(same, "m-3");
    assert_eq!(targets(&sent), [json!(neon)], "{sent}");
    answered(&neon, same);
    assert_eq!(told(&neon).iter().filter(|text| *text == same).count(), 1);

    // 4. An agent that is not there: the one that is gets its part, and the decision keeps
    // what could not be placed.
    let sent = dictate(ghost, "m-4");
    assert_eq!(
        (&sent["session"], targets(&sent)),
        (&json!(neon), vec![json!(neon)]),
        "{sent}"
    );
    let unplaced = &sent["orchestrator"]["decision"]["unplaced"];
    assert_eq!(
        unplaced,
        &json!([{"target_session": "ghost", "text": "Write me a poem.", "reason": "poem"}])
    );
    answered(&neon, "The badge is stale.");
    assert!(!told(&neon).iter().any(|text| text.contains("poem")));

    // The model was asked once for each message, and the decisions are kept with their parts.
    let written = std::fs::read_to_string(&asked).unwrap();
    assert!(written.lines().count() >= 4, "{written}");
    let decisions = host.get("/orchestrator/decisions?limit=5");
    let kept = decisions["decisions"].as_array().unwrap();
    let three_kept = kept.iter().find(|row| row["utterance"] == three).unwrap();
    assert_eq!(
        three_kept["dispatches"].as_array().unwrap().len(),
        3,
        "{three_kept}"
    );
}
