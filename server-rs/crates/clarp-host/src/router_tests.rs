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
}

#[test]
fn frontier_guard_rejects_weak_models_and_keeps_flagships() {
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
    assert_eq!(resolved.model.as_deref(), Some("gpt-6.3-astra"));
}

#[test]
fn parse_verdict_handles_canonical_and_legacy_shapes() {
    assert_eq!(
        parse_verdict(
            r#"{"action":"route","target_session":"agy-fae0","reason":"Shakespeare voice","clarify_question":null}"#
        )
        .unwrap(),
        Verdict::Route {
            target_session: "agy-fae0".to_string(),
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
