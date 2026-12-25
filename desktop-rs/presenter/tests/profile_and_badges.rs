use std::collections::HashMap;

use chrono::Utc;
use clarp_core::features::{DesktopFeatureRegistry, NavBadgeKind};
use clarp_core::json::Object;
use clarp_core::notify_events::{Event, Settings as NotifyEventSettings};
use clarp_core::prefs;
use clarp_core::settings::Settings;
use clarp_core::transit::{Flow, Step, options as transit_options};
use clarp_engine::transit::Options;
use clarp_presenter::badges::{BadgeSummaryPresenter, project_nav_badges};
use clarp_presenter::ports::{BadgeSummaryPort, Presenter, ProfileDataPort};
use clarp_presenter::profile::{
    ProfileHintInput, ProfilePresenter, SECTIONS, Shown, Stop, TransitChoiceVm, file_path,
    initial_transit_cursor, moved, moving_line, profile_hints, section, step_choice_index, stops,
    transit_move_cursor,
};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeProfilePort {
    chat_names: HashMap<String, String>,
    models: Vec<Value>,
    efforts: Vec<Value>,
    plan: Object,
    prompts: Vec<Value>,
    heartbeat: Object,
    mcp_servers: Vec<Value>,
    notify: Option<(NotifyEventSettings, String)>,
    artifacts: Vec<Value>,
    transit_offered: bool,
    transit_options: Options,
    transit_flow: Flow,
    transit_blocked: bool,
    transit_carries_tools: bool,
    casual_view_offered: bool,
    chat_view_menu_value: Option<&'static str>,
    chat_view_conversation: Option<bool>,
    proactive: Option<clarp_core::proactive::AgentProactive>,
}

impl ProfileDataPort for FakeProfilePort {
    fn chat_name(&self, session: &str) -> String {
        self.chat_names
            .get(session)
            .cloned()
            .unwrap_or_else(|| session.to_owned())
    }
    fn backend_options(&self) -> Vec<Value> {
        vec![json!({"id": "claude", "label": "Claude"}), json!({"id": "codex", "label": "Codex"})]
    }
    fn models_for_backend(&self, _backend: &str) -> Vec<Value> {
        self.models.clone()
    }
    fn efforts_for_model(&self, _backend: &str, _model: &str) -> Vec<Value> {
        self.efforts.clone()
    }
    fn profile_task_plan(&self) -> &Object {
        &self.plan
    }
    fn profile_prompts(&self) -> &[Value] {
        &self.prompts
    }
    fn profile_heartbeat(&self) -> &Object {
        &self.heartbeat
    }
    fn available_mcp_servers(&self) -> &[Value] {
        &self.mcp_servers
    }
    fn notification_settings_for(&self, _session: &str) -> Option<(&NotifyEventSettings, String)> {
        self.notify.as_ref().map(|(s, id)| (s, id.clone()))
    }
    fn artifacts_for_session(&self, _session: &str) -> Vec<Value> {
        self.artifacts.clone()
    }
    fn profile_loading(&self) -> bool {
        false
    }
    fn profile_prompts_loading(&self) -> bool {
        false
    }
    fn profile_prompts_have_more(&self) -> bool {
        true
    }
    fn profile_prompts_offered(&self) -> bool {
        true
    }
    fn chat_hidden_coordination(&self, _session: &str) -> bool {
        true
    }
    fn chat_coordination_choice(&self, _session: &str) -> String {
        "hide".to_owned()
    }
    fn chat_activity_choice(&self, _session: &str) -> Option<i32> {
        Some(1)
    }
    fn chat_view_offered(&self, _session: &str) -> bool {
        true
    }
    fn agent_proactive(&self, _session: &str) -> Option<clarp_core::proactive::AgentProactive> {
        self.proactive
    }
    fn casual_view_offered(&self, _session: &str) -> bool {
        self.casual_view_offered
    }
    fn chat_view_menu_value(&self, _session: &str) -> &'static str {
        self.chat_view_menu_value.unwrap_or("conversation")
    }
    fn chat_view_conversation(&self, _session: &str) -> bool {
        self.chat_view_conversation.unwrap_or(true)
    }
    fn profile_error(&self) -> &str {
        ""
    }
    fn transit_offered(&self, _session: &str) -> bool {
        self.transit_offered
    }
    fn transit_options(&self, _session: &str) -> Options {
        self.transit_options.clone()
    }
    fn transit_flow(&self, _session: &str) -> Flow {
        self.transit_flow.clone()
    }
    fn transit_blocked(&self, _session: &str) -> bool {
        self.transit_blocked
    }
    fn transit_carries_tools(&self, _session: &str) -> bool {
        self.transit_carries_tools
    }
}

struct FakeBadgePort {
    artifacts: usize,
    attention: usize,
    intentions: usize,
}

impl BadgeSummaryPort for FakeBadgePort {
    fn active_goal_count(&self) -> usize {
        6
    }
    fn artifact_library_count(&self) -> usize {
        self.artifacts
    }
    fn attention_count(&self) -> usize {
        self.attention
    }
    fn intentions_attention_count(&self) -> usize {
        self.intentions
    }
}

fn ids(stops: &[Stop]) -> Vec<&str> {
    stops.iter().map(|s| s.id.as_str()).collect()
}

#[test]
fn profile_keyboard_reaches_every_section_and_wraps_cards() {
    let shown = Shown {
        backend: true,
        plan: true,
        prompts_shown: true,
        prompts: 2,
        prompts_more: true,
        mcp: 1,
        schedules: 1,
        queue: true,
        ..Shown::default()
    };
    let all = stops(&shown);
    let found: Vec<Option<String>> = (1..=SECTIONS.len()).map(|d| section(&all, d)).collect();
    let want = [
        "publications",
        "images",
        "files",
        "terminal",
        "voice",
        "plan",
        "prompt:0",
        "model",
        "backend",
    ];
    assert_eq!(found, want.map(|w| Some(w.to_owned())));
    assert_eq!(section(&all, 10), None);
    assert!(ids(&all).contains(&"history-more"));
    assert!(!ids(&all).contains(&"saved-chats"));
    let with_saved_chats = stops(&Shown { saved_chats: true, ..shown });
    assert_eq!(moved(&with_saved_chats, "queue", 1, false).as_deref(), Some("saved-chats"));
    assert_eq!(moved(&with_saved_chats, "saved-chats", 1, false).as_deref(), Some("mcp:0"));
    assert!(ids(&all).contains(&"mcp:0"));
    assert!(ids(&all).contains(&"schedule:0"));
    assert_eq!(moved(&all, "", 1, false).as_deref(), Some("files"));
    assert_eq!(moved(&all, "files", -1, false).as_deref(), Some("files"));
    assert_eq!(moved(&all, "release", 1, false).as_deref(), Some("release"));
    assert_eq!(moved(&all, "relaunch", 1, true).as_deref(), Some("files"));
    assert_eq!(moved(&all, "files", -1, true).as_deref(), Some("relaunch"));

    let plain = stops(&Shown::default());
    assert_eq!(section(&plain, 6), None);
    assert_eq!(section(&plain, 9), None);
    assert_eq!(section(&plain, 1).as_deref(), Some("publications"));
}

#[test]
fn profile_proactive_rows_follow_check_in_only_for_an_eligible_agent() {
    use clarp_core::proactive::{AgentProactive, Choice};

    let plain = stops(&Shown::default());
    assert!(!ids(&plain).contains(&"second-thought") && !ids(&plain).contains(&"lingering"));
    let with = stops(&Shown { proactive: true, ..Shown::default() });
    let at = |id: &str| with.iter().position(|s| s.id == id);
    assert_eq!(at("second-thought"), at("heartbeat").map(|i| i + 1));
    assert_eq!(at("lingering"), at("heartbeat").map(|i| i + 2));
    assert!(with.iter().filter(|s| s.id == "lingering").all(|s| s.card == "autonomy"));

    let project = |proactive| {
        let port = FakeProfilePort { proactive, ..FakeProfilePort::default() };
        ProfilePresenter.project((&port, "rachel", &Object::new())).info
    };
    let older_host = project(None);
    assert!(!older_host.proactive_shown, "a Host without the feature shows no rows");
    let helper = project(Some(AgentProactive { eligible: false, ..AgentProactive::default() }));
    assert!(!helper.proactive_shown, "an ineligible agent shows no rows");
    let own = project(Some(AgentProactive { second_thought: Choice::Off, lingering: Choice::On, eligible: true }));
    assert!(own.proactive_shown);
    assert_eq!((own.second_thought_index, own.lingering_index), (2, 1), "0 Follow global setting, 1 On, 2 Off");
    let hints = profile_hints(
        &ProfileHintInput { cursor: "lingering".into(), ..ProfileHintInput::default() },
        |key| key.to_owned(),
    );
    let plain_hints = profile_hints(
        &ProfileHintInput { cursor: "voice".into(), ..ProfileHintInput::default() },
        |key| key.to_owned(),
    );
    let changes = |hints: &[(String, String)]| hints.iter().any(|(keys, _)| keys == "profile-left/profile-right");
    assert!(changes(&hints) && !changes(&plain_hints), "a drop-down row offers Left/Right to change it: {hints:?}");
}

#[test]
fn profile_notifications_per_event_replace_push_alerts() {
    let old = stops(&Shown::default());
    assert!(ids(&old).contains(&"push-alerts") && !ids(&old).contains(&"notify-preset"));
    let closed = stops(&Shown {
        notify_shown: true,
        notify_customize: true,
        ..Shown::default()
    });
    let at = |all: &[Stop], id: &str| all.iter().position(|s| s.id == id);
    assert_eq!(at(&closed, "push-alerts"), None);
    assert_eq!(
        at(&closed, "notify-customize"),
        at(&closed, "notify-preset").map(|i| i + 1)
    );
    let open = stops(&Shown {
        notify_shown: true,
        notify: 2,
        ..Shown::default()
    });
    assert_eq!(at(&open, "notify:0"), at(&open, "notify-preset").map(|i| i + 1));
    assert!(ids(&open).contains(&"notify:1") && !ids(&open).contains(&"notify-customize"));
}

#[test]
fn profile_transit_cursor_skips_disabled_and_stays_at_ends() {
    let enabled = [false, true, false, true, false];
    assert_eq!(transit_move_cursor(&enabled, 1, 1), 3);
    assert_eq!(transit_move_cursor(&enabled, 3, 1), 3);
    assert_eq!(transit_move_cursor(&enabled, 3, -1), 1);
    assert_eq!(transit_move_cursor(&enabled, 1, -1), 1);
    assert_eq!(transit_move_cursor(&enabled, -1, 1), 1);

    let choices = vec![
        TransitChoiceVm { id: "a".into(), enabled: false, current: true, ..Default::default() },
        TransitChoiceVm { id: "b".into(), enabled: true, current: false, ..Default::default() },
        TransitChoiceVm { id: "c".into(), enabled: true, current: true, ..Default::default() },
    ];
    assert_eq!(initial_transit_cursor(&choices), 2);
    assert_eq!(step_choice_index(0, 3, -1, false), None);
    assert_eq!(step_choice_index(0, 3, -1, true), Some(2));
    assert_eq!(step_choice_index(2, 3, 1, true), Some(0));
}

#[test]
fn profile_progress_requires_a_valid_pair_of_counts() {
    for (counts, expected) in [
        (json!({}), ""),
        (json!({"total_count": 3}), ""),
        (json!({"completed_count": 1}), ""),
        (json!({"completed_count": 0, "total_count": 0}), ""),
        (json!({"completed_count": -1, "total_count": 2}), ""),
        (json!({"completed_count": 4, "total_count": 3}), ""),
        (json!({"completed_count": 0, "total_count": 3}), "0/3"),
        (json!({"completed_count": 3, "total_count": 3}), "3/3"),
    ] {
        let mut plan = counts.as_object().unwrap().clone();
        plan.insert("items".into(), json!([{"title": "Probe"}]));
        let port = FakeProfilePort { plan, ..FakeProfilePort::default() };
        let projection = ProfilePresenter.project((&port, "ada-1", &Object::new()));
        assert_eq!(projection.info.plan_progress, expected, "{counts}");
        assert_eq!(projection.plan_items[0].title, "Probe");
    }
}

#[test]
fn profile_presenter_projects_complete_agent_state_and_transit() {
    clarp_core::i18n::set_current("en");
    let mut port = FakeProfilePort {
        models: vec![json!({"id": "sonnet", "label": "Sonnet"})],
        efforts: vec![json!({"id": "medium", "label": "Medium"})],
        mcp_servers: vec![json!("github"), json!({"name": "linear"})],
        transit_offered: true,
        transit_carries_tools: true,
        transit_options: Options {
            backends: transit_options(
                json!({
                    "providers": {
                        "codex": {
                            "label": "Codex",
                            "available": true,
                            "models": [{"id": "gpt-5", "label": "GPT-5", "default": true}]
                        }
                    }
                })
                .as_object()
                .unwrap(),
                &Utc::now(),
            ),
            loading: false,
            error: String::new(),
        },
        transit_flow: Flow {
            step: Step::Confirming {
                backend: "codex".into(),
                model: "gpt-5".into(),
            },
            target_model: "gpt-5".into(),
            request_id: String::new(),
            ended_transit: String::new(),
        },
        notify: Some((
            NotifyEventSettings {
                events: vec![Event {
                    id: "reply".into(),
                    message_key: "notify.event.reply".into(),
                    default: true,
                    on: true,
                }],
                agents: HashMap::new(),
                version: 1,
            },
            "agent-1".into(),
        )),
        ..FakeProfilePort::default()
    };
    port.plan = json!({
        "title": "Ship Wave 1",
        "completed_count": 2,
        "total_count": 4,
        "items": [{"title": "Extract presenter", "status": "completed", "subtasks": [{}, {}]}]
    })
    .as_object()
    .unwrap()
    .clone();
    port.heartbeat = json!({
        "schedule": {"dormant": true},
        "history": [{"text": "All clear"}]
    })
    .as_object()
    .unwrap()
    .clone();

    let details = json!({
        "name": "Ada",
        "backend": "claude",
        "model": "custom-model",
        "effort": "medium",
        "working_directory": "/work/repo",
        "state": "idle",
        "context_tokens": 50000,
        "context_window": 200000,
        "queue_count": 2,
        "heartbeat_enabled": true,
        "muted": false,
        "mcp_servers": ["github"],
        "schedules": [{"schedule_id": "s1", "name": "Nightly", "cron_expression": "0 3 * * *", "enabled": true}],
    })
    .as_object()
    .unwrap()
    .clone();

    let proj = ProfilePresenter.project((&port, "ada-1", &details));
    assert_eq!(proj.info.name, "Ada");
    assert_eq!(proj.info.initial, "A");
    assert_eq!(proj.model_ids, vec!["sonnet", "custom-model"]);
    assert_eq!(proj.info.model_index, 1);
    assert!((proj.info.context_fraction - 0.25).abs() < 1e-6);
    assert_eq!(proj.info.context_used, "25% used");
    assert_eq!(proj.info.queue_text, "2 waiting");
    assert_eq!(proj.info.plan_progress, "2/4");
    assert_eq!(proj.plan_items[0].steps, "2 steps");
    assert_eq!(proj.info.heartbeat_note, "Dormant");
    assert!(proj.info.mcp_shown);
    assert_eq!(proj.mcp.len(), 2);
    assert!(proj.mcp[0].on && !proj.mcp[1].on);
    assert_eq!(proj.notify_events.len(), 1);
    assert_eq!(proj.transit.picker.step, "confirm");
    assert!(proj.transit.picker.title.contains("Codex"));
    assert!(!proj.info.tool_activity_applies);

    // Moving line appears when step is Moving.
    port.transit_flow = Flow {
        step: Step::Moving {
            backend: "codex".into(),
            phase: clarp_core::transit::Phase::Translating,
            transit_id: "tr-1".into(),
        },
        target_model: "gpt-5".into(),
        request_id: String::new(),
        ended_transit: String::new(),
    };
    let line = moving_line(&port, "ada-1", "claude", "sonnet");
    assert!(!line.is_empty());
}

#[test]
fn profile_effort_fallback_preserves_ids_and_provider_labels() {
    let port = FakeProfilePort {
        efforts: vec![json!({"id":"high", "label":"Detailed"})],
        ..FakeProfilePort::default()
    };
    for (id, expected) in [("high", "Detailed"), ("xhigh", "Extra high"), ("custom-ID", "custom-ID")] {
        let details = json!({"backend":"claude", "model":"high", "effort":id});
        let vm = ProfilePresenter.project((&port, "ada-1", details.as_object().unwrap()));
        let selected = vm.info.effort_index as usize;
        assert_eq!(vm.effort_ids[selected], id);
        assert_eq!(vm.effort_labels[selected], expected);
        assert_eq!(vm.model_labels[vm.info.model_index as usize], "high");
    }
}

#[test]
fn profile_hints_and_file_url_decoding() {
    clarp_core::i18n::set_current("en");
    let confirm_input = ProfileHintInput {
        confirm: "release".into(),
        ..Default::default()
    };
    let confirm_hints = profile_hints(&confirm_input, |a| a.to_owned());
    assert_eq!(confirm_hints.len(), 2);
    assert_eq!(confirm_hints[0].1, "Release");

    let choice_input = ProfileHintInput {
        cursor: "model".into(),
        ..Default::default()
    };
    let choice_hints = profile_hints(&choice_input, |a| a.to_owned());
    assert!(choice_hints.iter().any(|(_, l)| l == "Change"));

    let artifacts = ProfileHintInput { cursor: "publications".into(), ..Default::default() };
    assert_eq!(SECTIONS[0], ("publications", "Artifacts"));
    assert!(profile_hints(&artifacts, str::to_owned).iter().any(|(key, label)| {
        key == "profile-enter" && label == "All artifacts"
    }));

    assert_eq!(
        file_path("file:///tmp/hello%20world/test%231.txt")
            .unwrap()
            .to_str()
            .unwrap(),
        "/tmp/hello world/test#1.txt"
    );
    assert_eq!(file_path("https://example.com"), None);
}

#[test]
fn badge_summary_presenter_enforces_module_gating_across_presets() {
    let port = FakeBadgePort {
        artifacts: 5,
        attention: 3,
        intentions: 4,
    };
    let mut registry = DesktopFeatureRegistry::from_catalog();

    // Full preset: all badges active.
    let mut settings = Settings::in_memory();
    registry.reconcile_for_settings(&settings, None, &[]);
    let full = BadgeSummaryPresenter.project((&registry, &port));
    assert_eq!(full.count_for(NavBadgeKind::Artifacts), 5);
    assert_eq!(full.count_for(NavBadgeKind::Attention), 3);
    assert_eq!(full.count_for(NavBadgeKind::IntentionsAttention), 4);
    assert_eq!(full.count_for(NavBadgeKind::Goals), 6);
    assert_eq!(full.total_attention(), 7);

    // Standard preset: Intentions disabled -> intentions badge must be 0.
    prefs::set_text(&mut settings, "modulespreset", "standard").unwrap();
    registry.reconcile_for_settings(&settings, None, &[]);
    let standard = project_nav_badges(&registry, &port);
    assert_eq!(standard.count_for(NavBadgeKind::Goals), 0);
    assert_eq!(standard.artifacts, 5);
    assert_eq!(standard.attention, 3);
    assert_eq!(standard.intentions_attention, 0);

    // Minimal preset: Updates and Intentions disabled -> only Core artifacts badge stays.
    prefs::set_text(&mut settings, "modulespreset", "minimal").unwrap();
    registry.reconcile_for_settings(&settings, None, &[]);
    let minimal = project_nav_badges(&registry, &port);
    assert_eq!(minimal.artifacts, 5);
    assert_eq!(minimal.attention, 0);
    assert_eq!(minimal.intentions_attention, 0);
    assert_eq!(minimal.total_attention(), 0);
}

#[test]
fn profile_presenter_gates_casual_chat_view_choice_and_projects_selection_index() {
    let details = json!({"name": "Rachel", "backend": "claude", "model": "opus", "state": "idle"})
        .as_object()
        .cloned()
        .unwrap();

    // Without casual_view: 3 options (Follow Settings, Conversation, Session).
    let legacy = FakeProfilePort {
        casual_view_offered: false,
        chat_view_menu_value: Some("session"),
        chat_view_conversation: Some(false),
        ..Default::default()
    };
    let legacy_proj = ProfilePresenter.project((&legacy, "rachel", &details));
    assert_eq!(legacy_proj.chat_view_choices.len(), 3);
    assert_eq!(legacy_proj.info.chat_view_index, 2);
    assert!(legacy_proj.info.tool_activity_applies);

    // With casual_view: 4 options including Casual at index 3, hiding Tool activity.
    let casual = FakeProfilePort {
        casual_view_offered: true,
        chat_view_menu_value: Some("casual"),
        chat_view_conversation: Some(true),
        ..Default::default()
    };
    let casual_proj = ProfilePresenter.project((&casual, "rachel", &details));
    assert_eq!(casual_proj.chat_view_choices.len(), 4);
    assert_eq!(casual_proj.chat_view_choices[3], "Casual");
    assert_eq!(casual_proj.info.chat_view_index, 3);
    assert!(!casual_proj.info.tool_activity_applies);
}
