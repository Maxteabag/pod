use super::*;

fn sample_candidate() -> Candidate {
    Candidate {
        event_kind: "reply".to_string(),
        agent_name: "Infra Monitor".to_string(),
        agent_id: "agent-infra".to_string(),
        session: "infra-monitor".to_string(),
        message: "URGENT: Production Pod Host crashed after deploy; rollback failed.".to_string(),
        owner_request: None,
        desk_active: false,
        last_read_age_secs: Some(600),
        active_voice_call: false,
        local_time_hhmm: "16:10".to_string(),
        recent_pushes: Vec::new(),
        is_janitor: false,
        static_alert_on: false,
        is_explicit_approval_gate: false,
        decision_age_secs: None,
        asked_from_desktop: false,
        asked_again_if_silent: false,
        earlier_silences: 0,
    }
}

#[test]
fn an_approval_the_model_would_have_kept_quiet_is_logged_with_what_it_chose() {
    let mut approval = sample_candidate();
    approval.event_kind = "needs_you".to_string();
    approval.is_explicit_approval_gate = true;
    approval.decision_age_secs = Some(0);
    approval.message = "Send the offer to the customer?".to_string();
    let verdict = evaluate_guarded(false, true, &approval, |_| {
        Ok(r#"{"decision":"SILENT","reasoning":"They are reading it."}"#.to_string())
    });
    let record = verdict_record("d1", &approval, &verdict);
    assert_eq!(record["about"], "d1");
    assert_eq!(record["approval"], true);
    assert_eq!(record["decision"], "PUSH_NOW");
    assert_eq!(record["model_decision"], "SILENT");
    assert_eq!(record["source"], "safety_gate");
    assert_eq!(record["reasoning"], "They are reading it.");
    assert_eq!(record["asked_again"], false);
    assert!(!record.to_string().contains("offer to the customer"));

    // One the model let through says so, and names no other choice.
    let verdict = evaluate_guarded(false, true, &approval, |_| {
        Ok(r#"{"decision":"PUSH_NOW","reasoning":"It blocks the agent."}"#.to_string())
    });
    let record = verdict_record("d1", &approval, &verdict);
    assert_eq!(record["source"], "frontier_model");
    assert!(record.get("model_decision").is_none());
}

#[test]
fn a_question_kept_off_the_phone_is_asked_about_after_three_minutes_and_then_less_often() {
    let minutes = |silences| recheck_after(silences).as_secs() / 60;
    assert_eq!(
        [minutes(1), minutes(2), minutes(3), minutes(4)],
        [3, 6, 12, 24]
    );
    assert_eq!(recheck_after(u32::MAX), RECHECK_MOST);
}

#[test]
fn the_model_is_told_what_every_fact_it_is_given_means() {
    let facts = serde_json::to_value(sample_candidate()).unwrap();
    for fact in facts.as_object().unwrap().keys() {
        let named = matches!(
            fact.as_str(),
            "event_kind" | "agent_name" | "agent_id" | "session"
        );
        assert!(
            named || INSTRUCTIONS.contains(fact.as_str()),
            "the prompt does not explain {fact}"
        );
    }
}

#[test]
fn parses_every_outcome_across_openai_claude_and_agy_formats() {
    // OpenAI / Codex strict JSON output
    let openai =
        r#"{"decision":"RING_URGENT","reasoning":"Live outage requires immediate attention."}"#;
    let v1 = parse_verdict(openai).unwrap();
    assert_eq!(v1.decision, Decision::RingUrgent);
    assert!(v1.decision.pushes() && v1.decision.is_urgent());

    // Claude fenced markdown JSON output
    let claude = "```json\n{\"decision\": \"PUSH_NOW\", \"reasoning\": \"Approval gate blocks email.\"}\n```";
    let v2 = parse_verdict(claude).unwrap();
    assert_eq!(v2.decision, Decision::PushNow);
    assert!(v2.decision.pushes() && !v2.decision.is_urgent());

    // AGY output with trailing metadata
    let agy = "Here is the decision:\n{\"decision\":\"SILENT\",\"reasoning\":\"Repeated janitor storm.\"}\nInteraction ID: abc-123";
    let v3 = parse_verdict(agy).unwrap();
    assert_eq!(v3.decision, Decision::Silent);
    assert!(!v3.decision.pushes());

    // Silent outcome (case-insensitive normalization)
    let silent = r#"{"decision":"silent","reasoning":"Chat read 4s ago."}"#;
    let v4 = parse_verdict(silent).unwrap();
    assert_eq!(v4.decision, Decision::Silent);
    assert!(!v4.decision.pushes());

    // Rejects unknown decision values and non-JSON
    assert!(parse_verdict(r#"{"decision":"MAYBE","reasoning":"?"}"#).is_err());
    assert!(parse_verdict("not json at all").is_err());
}

#[test]
fn the_model_is_offered_only_outcomes_this_host_carries_out() {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let offered: Vec<&str> = schema["properties"]["decision"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|outcome| outcome.as_str().unwrap())
        .collect();
    assert_eq!(offered, ["RING_URGENT", "PUSH_NOW", "SILENT"]);
    for outcome in offered {
        assert_eq!(Decision::parse(outcome).unwrap().as_str(), outcome);
        assert!(INSTRUCTIONS.contains(&format!("- {outcome}: ")));
    }
    assert!(!INSTRUCTIONS.to_lowercase().contains("digest"));
}

#[test]
fn finished_work_filed_in_a_digest_that_does_not_exist_follows_the_owners_switch() {
    let mut finished = sample_candidate();
    finished.message = "The build is uploaded and every check passed.".to_string();
    let digest = |_: &Reading| {
        Ok(r#"{"decision":"AMBIENT_DIGEST","reasoning":"Routine completion."}"#.to_string())
    };

    finished.static_alert_on = true;
    let told = evaluate_guarded(false, true, &finished, digest);
    assert_eq!(told.decision, Decision::PushNow);
    assert_eq!(told.source, VerdictSource::FailSafe);

    finished.static_alert_on = false;
    let untold = evaluate_guarded(false, true, &finished, digest);
    assert_eq!(untold.decision, Decision::Silent);
}

#[test]
fn the_model_reads_the_whole_message_and_is_told_where_an_enormous_one_is_cut() {
    let mut candidate = sample_candidate();
    candidate.message = message_for_model(&format!(
        "{} The deploy is blocked until you sign in.",
        "All is well. ".repeat(400)
    ));
    let mut asked = String::new();
    evaluate_guarded(false, true, &candidate, |reading| {
        asked.clone_from(&reading.asked);
        Err("not asked".to_string())
    });
    assert!(asked.contains("blocked until you sign in."));
    assert!(!asked.contains("left out"));

    let enormous = format!("begin{}end", "å".repeat(MAX_MESSAGE_CHARS));
    let given = message_for_model(&enormous);
    assert!(given.starts_with("begin") && given.ends_with("end"));
    assert!(given.contains("[... 8 characters left out here ...]"));
}

#[test]
fn lockdown_mode_has_absolute_precedence_and_never_invokes_arbiter() {
    let mut candidate = sample_candidate();
    candidate.is_explicit_approval_gate = true;
    candidate.event_kind = "needs_you".to_string();
    candidate.static_alert_on = true;

    let mut invoked = false;
    let verdict = evaluate_guarded(true, true, &candidate, |_| {
        invoked = true;
        Ok(r#"{"decision":"RING_URGENT","reasoning":"urgent"}"#.to_string())
    });
    assert!(!invoked, "arbiter must never run while Lockdown is active");
    assert_eq!(verdict.decision, Decision::Silent);
    assert_eq!(verdict.source, VerdictSource::Lockdown);
}

#[test]
fn explicit_approval_gate_cannot_be_silently_dropped_by_model_or_error() {
    let mut candidate = sample_candidate();
    candidate.event_kind = "needs_you".to_string();
    candidate.is_explicit_approval_gate = true;
    candidate.static_alert_on = true;

    // Even if model outputs SILENT, deterministic safety physics preserves PUSH_NOW.
    let v_model = evaluate_guarded(false, true, &candidate, |_| {
        Ok(r#"{"decision":"SILENT","reasoning":"quiet"}"#.to_string())
    });
    assert_eq!(v_model.decision, Decision::PushNow);
    assert_eq!(v_model.source, VerdictSource::SafetyGate);

    // Even if model times out / errors, explicit approval gate still pushes safely.
    let v_err = evaluate_guarded(false, true, &candidate, |_| Err("timeout".to_string()));
    assert_eq!(v_err.decision, Decision::PushNow);
    assert_eq!(v_err.source, VerdictSource::SafetyGate);
}

fn told(agent_name: &str, text: &str) -> RecentPush {
    RecentPush {
        agent_name: agent_name.to_string(),
        event_kind: "reply",
        secs_ago: 60,
        text: text.to_string(),
    }
}

#[test]
fn an_account_notice_the_model_did_not_judge_follows_the_owners_switch() {
    let mut notice = sample_candidate();
    notice.event_kind = "account".to_string();
    notice.is_janitor = true;
    notice.static_alert_on = true;
    notice.message = "Claude auth repair requires manual sign-in.".to_string();
    let judged = |notice: &Candidate| {
        evaluate_guarded(false, true, notice, |_| Err("signed out".to_string()))
    };
    assert_eq!(judged(&notice).decision, Decision::PushNow);
    // Neither what the phone was told lately nor a desk, which shows no such notice, keeps it back.
    notice.recent_pushes = vec![told("Hotseat", "Claude is out until 14:00."); 9];
    notice.desk_active = true;
    let verdict = judged(&notice);
    assert_eq!(verdict.decision, Decision::PushNow);
    assert_eq!(verdict.source, VerdictSource::FailSafe);
    assert!(verdict.reasoning.contains("signed out"), "{verdict:?}");
    notice.static_alert_on = false;
    assert_eq!(judged(&notice).decision, Decision::Silent);
}

#[test]
fn the_model_reads_what_the_owner_asked_and_what_the_phone_was_told() {
    let mut candidate = sample_candidate();
    candidate.owner_request = Some(OwnerRequest {
        text: "Only disturb me if it fails.".to_string(),
        secs_ago: 90,
    });
    candidate.recent_pushes = vec![told("Harbor", "The shop is down.")];
    let mut asked = String::new();
    let verdict = evaluate_guarded(false, true, &candidate, |reading| {
        asked.clone_from(&reading.asked);
        Err("not asked".to_string())
    });
    for words in [
        "Only disturb me if it fails.",
        "The shop is down.",
        "Harbor",
    ] {
        assert!(asked.contains(words), "{asked}");
    }
    // The Host's log holds neither.
    let record = verdict_record("d1", &candidate, &verdict);
    assert_eq!(record["owner_request"], true);
    assert_eq!(record["recent_pushes"], 1);
    assert!(!record.to_string().contains("disturb me"));
    assert!(!record.to_string().contains("shop is down"));
}

#[test]
fn the_prompt_says_how_far_back_the_pushes_go() {
    let hours = history::RECENT_MS / 3_600_000;
    assert!(INSTRUCTIONS.contains(&format!("the last {hours} hours")));
    assert!(INSTRUCTIONS.contains(&format!("at most {}", history::MOST_PUSHES)));
}

#[test]
fn fail_safe_preserves_needs_you_and_the_owners_choice_of_replies() {
    // Explicit non-janitor needs_you -> PUSH_NOW on arbiter error.
    let mut needs = sample_candidate();
    needs.event_kind = "needs_you".to_string();
    needs.is_janitor = false;
    needs.static_alert_on = true;
    let v_needs = evaluate_guarded(false, true, &needs, |_| Err("timeout".to_string()));
    assert_eq!(v_needs.decision, Decision::PushNow);
    assert_eq!(v_needs.source, VerdictSource::FailSafe);

    // Needs-only reply (static_alert_on=false) stays SILENT on arbiter error,
    // but escalates to RING_URGENT when the frontier model catches an outage.
    let outage = sample_candidate();
    let v_fallback = evaluate_guarded(false, true, &outage, |_| Err("timeout".to_string()));
    assert_eq!(v_fallback.decision, Decision::Silent);
    let v_caught = evaluate_guarded(false, true, &outage, |_| {
        Ok(r#"{"decision":"RING_URGENT","reasoning":"Live outage"}"#.to_string())
    });
    assert_eq!(v_caught.decision, Decision::RingUrgent);
    assert_eq!(v_caught.source, VerdictSource::FrontierModel);
}

#[test]
fn a_model_goes_only_to_the_tool_it_was_chosen_for() {
    let asked = |backend: &str, model: &str| {
        let defaults = JanitorDefaults {
            backend: backend.into(),
            model: model.into(),
            effort: String::new(),
        };
        let runtime = choose_runtime(&defaults, Some("claude"), Some("claude-opus-5-6")).unwrap();
        (runtime.backend, runtime.model)
    };
    assert_eq!(
        asked("agy-acp", "gemini-helium-medium"),
        ("agy-acp".into(), Some("gemini-helium-medium".into()))
    );
    // The owner's Fast tier is used as it is set.
    assert_eq!(
        asked("agy-acp", "gemini-3.8-flash"),
        ("agy-acp".into(), Some("gemini-3.8-flash".into()))
    );
    // A default that cannot be asked read-only keeps its model to itself.
    assert_eq!(
        asked("grok", "grok-5"),
        ("claude".into(), Some("claude-opus-5-6".into()))
    );
}

#[test]
fn ring_urgent_elevation_sets_time_sensitive_and_sound() {
    let mut payload = json!({
        "aps": {
            "alert": { "title": "Infra Monitor", "body": "Host crashed" },
            "interruption-level": "active",
            "relevance-score": 0.5
        },
        "needs_response": false
    });
    elevate_urgent_payload(&mut payload);
    assert_eq!(payload["aps"]["interruption-level"], "time-sensitive");
    assert_eq!(payload["aps"]["sound"], "default");
    assert_eq!(payload["aps"]["relevance-score"], 1.0);
    assert_eq!(payload["needs_response"], true);
    assert_eq!(payload["attention_decision"], "RING_URGENT");
}
