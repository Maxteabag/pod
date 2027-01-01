use super::*;

fn agent(backend: &str, model: &str) -> AgentRecord {
    AgentRecord {
        backend: backend.into(),
        model: model.into(),
        effort: "low".into(),
        ..AgentRecord::default()
    }
}

#[tokio::test]
async fn without_account_offers_both_checks_stay_on_the_agents_model_at_its_highest_effort() {
    let models = crate::models::Shelf::default();
    let mut settings = Settings::default();
    settings
        .apply(&json!({"provider":"agent","effort":"medium"}))
        .unwrap();
    for (backend, model, asked, highest) in [
        ("claude", "claude-sonnet-5-6", "claude-sonnet-5-6", "max"),
        ("codex", "gpt-5.5", "gpt-5.5", "xhigh"),
        ("codex", "gpt-6-luna", "gpt-6-luna", "max"),
        ("codex", "gpt-6.2-astra", "gpt-6.2-astra", "max"),
        ("codex", "gpt-6.3-astra", "gpt-6.3-astra", "max"),
        (
            "agy-acp",
            "gemini-4-carbon-low",
            "gemini-4-carbon-high",
            "high",
        ),
        (
            "agy-acp",
            "gemini-4-neon-medium",
            "gemini-4-neon-xhigh",
            "xhigh",
        ),
    ] {
        let tap = settings
            .clone()
            .resolved(&models, &agent(backend, model), None)
            .await;
        assert_eq!(tap.provider, backend);
        assert_eq!(tap.model_asked().as_deref(), Some(asked));
        assert_eq!(tap.effort_asked().as_deref(), Some(highest));
        assert_eq!(deep_research::effort(&tap).as_deref(), Some(highest));
    }
}

#[tokio::test]
async fn unsupported_agents_keep_the_deep_tool_and_explain_the_switch() {
    let models = crate::models::Shelf::default();
    let mut settings = Settings::default();
    settings
        .apply(&json!({"provider":"codex","model":"gpt-5.5","effort":"medium"}))
        .unwrap();
    settings.apply(&json!({"provider":"agent"})).unwrap();
    for record in [
        agent("opencode", "private"),
        agent("grok", "grok"),
        agent("muse", "muse"),
        agent("deepseek", "deepseek"),
    ] {
        let tap = settings.clone().resolved(&models, &record, None).await;
        assert_eq!(tap.provider, "codex");
        assert_eq!(tap.model, "gpt-5.5");
        assert_eq!(tap.effort, "xhigh");
        assert!(tap.selection.fallback.contains(&record.backend));
        assert!(tap.selection.fallback.contains("codex"));
    }
    assert_eq!(settings.effort, "medium");
}

#[tokio::test]
async fn explicit_providers_keep_their_own_model_and_effort_and_clear_the_previous_tools_effort() {
    let models = crate::models::Shelf::default();
    let mut settings = Settings::default();
    for provider in PROVIDERS {
        settings.apply(&json!({"provider":"agent"})).unwrap();
        settings
            .apply(&json!({"provider":provider,"model":"chosen","effort":"medium"}))
            .unwrap();
        assert_eq!(settings.told(0)["provider"], provider);
        let tap = settings
            .clone()
            .resolved(&models, &agent("codex", "gpt-5.5"), None)
            .await;
        assert_eq!(tap.provider, provider);
        assert_eq!(tap.model, "chosen");
        assert_eq!(tap.effort, "medium");
    }
    settings.apply(&json!({"provider":"claude"})).unwrap();
    assert_eq!(settings.model, DEFAULT_MODEL);
    assert_eq!(settings.effort_asked(), None);
}

#[tokio::test]
async fn missing_lists_keep_the_tool_even_with_no_explicit_model() {
    let shelf = crate::models::Shelf::default();
    let settings = Settings {
        follow_agent: true,
        provider: "codex".into(),
        ..Settings::default()
    };
    for (tool, current, expected) in [
        ("claude", "", ""),
        ("agy-acp", "", ""),
        ("codex", "", ""),
        ("claude", "private-model", "private-model"),
    ] {
        let selected = settings
            .clone()
            .resolved(&shelf, &agent(tool, current), None)
            .await;
        assert_eq!(selected.provider, tool);
        assert_eq!(selected.model, expected);
        assert!(selected.selection.fallback.contains("unavailable"));
        assert_eq!(selected.effort_asked(), None);
    }
}
