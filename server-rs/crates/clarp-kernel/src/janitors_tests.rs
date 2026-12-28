use super::*;

#[test]
fn a_janitor_that_cannot_run_is_told_which_jobs_do_not_run_here() {
    for job in RUN_HERE {
        assert!(runs_here(job, false) && runs_here(job, true), "{job}");
    }
    assert!(!runs_here(SEATS_JOB, false) && runs_here(SEATS_JOB, true));
    for job in ["heartbeat-decider", "task-labels", ""] {
        assert!(!runs_here(job, false) && !runs_here(job, true), "{job}");
    }
    assert_eq!(
        cannot_run(false),
        "This Host does not run a janitor whose job is Hotseat switcher or \
         Task labels: this janitor is made, set and paused here, and nothing \
         starts it. Nothing was turned on. The Hotseat switcher runs on a \
         Host that keeps the logins itself (--accounts select) and was told the owner's tool \
         for the account seats."
    );
    assert_eq!(
        cannot_run(true),
        "This Host does not run a janitor whose job is \
         Task labels: this janitor is made, set and paused here, and nothing starts it. \
         Nothing was turned on."
    );
}

/// Antigravity over ACP shares the plain card's conversation store, so its janitors are
/// shut off from it the same way: an isolated run is taken for either card, and a
/// janitor seeded isolated keeps it.
#[test]
fn a_janitor_on_either_antigravity_card_can_run_isolated() {
    for backend in ["agy", "agy-acp"] {
        let run = execution(
            "scheduled-prompt",
            Some(&json!({"isolated": true})),
            backend,
        )
        .unwrap_or_else(|refused| panic!("{backend}: {refused:?}"));
        assert_eq!(
            Value::Object(run),
            json!({"executor": "ephemeral", "provider": backend, "isolated": true}),
            "{backend}"
        );
        assert_eq!(
            Value::Object(execution("scheduled-prompt", None, backend).unwrap()),
            json!({"executor": "ephemeral", "provider": backend}),
            "{backend}"
        );
        assert!(isolates(backend), "{backend}");
    }
    let saved = json!({"executor":"ephemeral","provider":"agy","isolated":true});
    let run = execution("scheduled-prompt", Some(&saved), "agy-acp").unwrap();
    assert_eq!(Value::Object(run), saved);
    // The other cards are refused as before, and in the same words.
    let refused = execution(
        "scheduled-prompt",
        Some(&json!({"isolated": true})),
        "claude",
    );
    assert!(format!("{refused:?}").contains("Isolated execution is an Antigravity option"));
    assert!(!isolates("claude"));
}

#[test]
fn enabling_delegator_skips_retired_templates_and_tuning_preserves_enabled() {
    use std::collections::BTreeMap;

    use crate::janitors::book::{Agent, Asked, Book, Config, Effect, World};

    struct TestWorld(BTreeMap<String, Agent>);
    impl World for TestWorld {
        fn agent(&self, key: &str) -> Option<Agent> {
            self.0
                .get(key)
                .or_else(|| self.0.values().find(|a| a.session == key))
                .cloned()
        }
        fn zone(&self, _name: &str) -> bool {
            true
        }
        fn draw(&mut self) -> String {
            "att-1".to_string()
        }
        fn backend(&self, name: &str) -> bool {
            matches!(name, "agy" | "agy-acp" | "codex")
        }
        fn model(&self, _backend: &str, _model: &str) -> bool {
            true
        }
        fn efforts(&self, _backend: &str) -> Vec<String> {
            vec!["low".into(), "medium".into(), "high".into()]
        }
        fn base_interval(&self, _expression: &str, _zone: &str, _now_ms: i64) -> i64 {
            3600
        }
        fn next_run(&self, _expression: &str, _zone: &str, _from_ms: i64) -> Option<i64> {
            None
        }
        fn directory(&self, path: &str) -> String {
            path.to_string()
        }
        fn drawn(&mut self) -> String {
            "drawn-1".to_string()
        }
        fn face(&self, file: &str) -> String {
            file.to_string()
        }
    }

    let delegator_id = own_id("message-delegator").unwrap().to_string();
    let retired_id = "6a65e11f-224e-563c-9786-798679e93d4d".to_string();
    let mut agents = BTreeMap::new();
    agents.insert(
        delegator_id.clone(),
        Agent {
            agent_id: delegator_id.clone(),
            session: "clarp-message-delegator".to_string(),
            name: "Message delegator".to_string(),
            backend: "agy-acp".to_string(),
            is_janitor: true,
            ..Agent::default()
        },
    );
    agents.insert(
        retired_id.clone(),
        Agent {
            agent_id: retired_id.clone(),
            session: "clarp-label-auditor".to_string(),
            name: "Label auditor".to_string(),
            backend: "codex".to_string(),
            is_janitor: true,
            ..Agent::default()
        },
    );
    let mut world = TestWorld(agents);
    let mut book = Book::default();
    let now = 1_800_000_000_000;
    book.install(
        "message-delegator",
        &delegator_id,
        Config {
            template_id: "message-delegator".to_string(),
            enabled: false,
            revision: 1,
            generation: 1,
            execution: json!({ "executor": "ephemeral", "provider": "agy" })
                .as_object()
                .unwrap()
                .clone(),
            created_at: now,
            updated_at: now,
            ..Config::default()
        },
        vec![Attachment {
            attachment_id: "builtin-message-delegator-v1".to_string(),
            trigger_id: "routing-requested".to_string(),
            trigger_version: 1,
            enabled: true,
            config: Map::new(),
        }],
    );
    // Simulate a legacy enabled janitor whose template was removed from the catalogue.
    book.configs.insert(
        retired_id,
        Config {
            template_id: "label-auditor".to_string(),
            enabled: true,
            revision: 2,
            generation: 2,
            created_at: now,
            updated_at: now,
            ..Config::default()
        },
    );

    // Enabling the built-in delegator must succeed despite the retired enabled janitor.
    book.set_enabled("clarp-message-delegator", &json!(1), true, &world, now)
        .expect("enabling delegator should ignore retired templates");
    assert!(book.configs[&delegator_id].enabled);
    assert_eq!(book.configs[&delegator_id].revision, 2);

    // Tuning only model/effort must preserve enabled=true.
    let tune: Asked = json!({ "model": "gemini-4-neon-medium", "effort": "medium" })
        .as_object()
        .unwrap()
        .clone();
    let effects = book
        .configure("clarp-message-delegator", &json!(2), &tune, &mut world, now)
        .expect("tuning model/effort should succeed");
    assert!(book.configs[&delegator_id].enabled);
    assert_eq!(book.configs[&delegator_id].revision, 3);
    assert_eq!(
        effects,
        vec![Effect::Tune {
            agent_id: delegator_id.clone(),
            backend: None,
            model: Some("gemini-4-neon-medium".to_string()),
            effort: Some("medium".to_string()),
        }]
    );

    // Saving options also preserves the switch and advances the revision once.
    let structural: Asked = json!({ "options": { "timeout_ms": 45_000 } })
        .as_object()
        .unwrap()
        .clone();
    book.configure(
        "clarp-message-delegator",
        &json!(3),
        &structural,
        &mut world,
        now,
    )
    .expect("structural configure should succeed");
    let saved = &book.configs[&delegator_id];
    assert!(saved.enabled);
    assert_eq!(saved.options["timeout_ms"], 45_000);
    assert_eq!((saved.revision, saved.generation), (4, 4));
}
