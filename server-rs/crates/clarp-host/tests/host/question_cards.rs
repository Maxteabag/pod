//! The Host's tests of a question card an agent asks its user with. One file a piece,
//! declared in `host.rs`.

use super::*;

#[test]
fn a_question_can_offer_only_the_listed_options() {
    let place = Place::new("question-no-custom");
    let host = place.start();
    let session = host.new_agent("Asker");
    let options = r#"[{"id":"a","label":"First"},{"id":"b","label":"Second"}]"#;
    let question = |flag: &str| {
        tool(
            &host,
            &place.root,
            None,
            &[
                "clarp-agent-artifacts",
                "question",
                &session,
                "Choose",
                "Which?",
                options,
                flag,
            ],
        )
    };
    let (exit, body, stderr) = question("--dry-run");
    assert_eq!(exit, 0, "{stderr}");
    let dry: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(dry["body"]["allow_custom_text"], true);

    let (exit, _, stderr) = question("--no-custom=true");
    assert_ne!(exit, 0);
    assert_eq!(
        stderr.trim(),
        "agent_artifacts: argument --no-custom: ignored explicit argument 'true'"
    );

    let (exit, body, stderr) = question("--no-custom");
    assert_eq!(exit, 0, "{stderr}");
    let artifact: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(artifact["decision"]["allow_custom_text"], false);
    let id = artifact["decision"]["decision_id"].as_str().unwrap();
    let resolve = format!("/decisions/{id}/resolve");
    let (status, refusal) = host.ask(
        "POST",
        &resolve,
        Some(&json!({"answer":{"text":"Something else"}, "expected_revision":1})),
    );
    assert_eq!(status, 409, "{refusal}");
    assert_eq!(refusal["error"], "custom text answers are not enabled");
    let (status, selected) = host.ask(
        "POST",
        &resolve,
        Some(&json!({"answer":{"option_id":"b"}, "expected_revision":1})),
    );
    assert_eq!(status, 200, "{selected}");
    assert_eq!(
        selected["artifact"]["decision"]["answer"]["label"],
        "Second"
    );
}

#[test]
fn decision_snooze_persists_and_can_be_cleared_by_the_owner() {
    let place = Place::new("decision-snooze");
    let host = place.start_with_token("owner-secret");
    let session = host.new_agent("Snoozed asker");
    let (status, asked) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session": session, "question": "Should we ship?"
        })),
    );
    assert_eq!(status, 201, "{asked}");
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let route = format!("/decisions/{id}/snooze");
    let (limited, _) = pair(&host, "Limited", "limited");
    let duration = json!({"duration_secs": 86_400, "expected_revision": 1});
    assert_eq!(
        host.ask_as(&limited, "POST", &route, Some(&duration)).0,
        403
    );
    for bad in [
        json!({}),
        json!({"duration_secs": 0}),
        json!({"clear": true, "until_ms": null}),
    ] {
        assert_eq!(host.ask("POST", &route, Some(&bad)).0, 400, "{bad}");
    }
    // A quarter away is as good a moment as tomorrow.
    let quarter = host.post(&route, json!({"duration_secs": 90 * 86_400}));
    let until = quarter["artifact"]["decision"]["snoozed_until"].as_i64();
    assert!(until.unwrap() > now_ms() + 89 * 86_400_000, "{quarter}");
    let set = host.post(
        &route,
        json!({"duration_secs": 86_400, "expected_revision": 2}),
    );
    let decision = &set["artifact"]["decision"];
    assert_eq!(decision["status"], "pending");
    assert_eq!(decision["revision"], 3);
    let until = decision["snoozed_until"].as_i64().unwrap();
    assert_eq!(host.get("/attention")["count"], 0);
    drop(host);

    let host = place.start_with_token("owner-secret");
    let inbox = host.get("/attention");
    assert_eq!(inbox["count"], 0);
    assert_eq!(inbox["snoozed_items"][0]["snoozed_until"], until);
    assert_eq!(
        host.ask(
            "POST",
            &route,
            Some(&json!({"clear": true, "expected_revision": 1}))
        )
        .0,
        409
    );
    let (full, _) = pair(&host, "Full", "full");
    let (status, reset) = host.ask_as(&full, "POST", &route, Some(&json!({"until_ms": null})));
    assert_eq!(status, 200, "{reset}");
    assert!(reset["artifact"]["decision"].get("snoozed_until").is_none());
    assert_eq!(host.get("/attention")["count"], 1);
}

#[test]
fn decision_snooze_wakes_attention_at_its_deadline() {
    let place = Place::new("decision-snooze-wake");
    let host = place.start();
    let session = host.new_agent("Asker");
    let events = host.listen();
    let (status, asked) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session": session, "question": "Should we ship?"
        })),
    );
    assert_eq!(status, 201, "{asked}");
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let attention_counts = || {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event["type"] == "attention-updated")
            .filter_map(|event| event["attention_count"].as_i64())
            .collect::<Vec<_>>()
    };
    let pending_on_agent = || {
        let snapshot = host.get("/agents/snapshot");
        snapshot["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["session"] == session)
            .unwrap()["pending_decision_count"]
            .as_i64()
            .unwrap()
    };
    wait_for("initial attention badge", || {
        attention_counts().last() == Some(&1)
    });
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        + 1_500;
    let set = host.post(
        &format!("/decisions/{id}/snooze"),
        json!({"until_ms": until}),
    );
    assert_eq!(set["artifact"]["decision"]["snoozed_until"], until);
    assert_eq!(host.get("/attention")["count"], 0);
    assert_eq!(pending_on_agent(), 0);
    wait_for(
        "attention clears and returns without a client request",
        || attention_counts().ends_with(&[1, 0, 1]),
    );
    assert_eq!(pending_on_agent(), 1);
    let inbox = host.get("/attention");
    assert_eq!(inbox["count"], 1);
    assert_eq!(inbox["items"][0]["decision_id"], id);
    assert_eq!(inbox["items"][0]["status"], "pending");
    assert!(inbox["items"][0].get("snoozed_until").is_none());
    assert_eq!(inbox["snoozed_items"], json!([]));
}
