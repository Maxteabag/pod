use super::*;

#[test]
fn full_preset_activates_all_nav_items_commands_and_settings_sections() {
    let mut registry = DesktopFeatureRegistry::from_catalog();
    let settings = Settings::in_memory(); // defaults to Full preset
    let delta = registry.reconcile_for_settings(&settings, None, &[]);
    assert!(delta.changed());
    assert_eq!(registry.active_count(), ClarpModule::ALL.len());

    let primary_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Primary)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        primary_ids,
        vec![
            "nav.chats",
            "nav.search",
            "nav.artifacts",
            "nav.uploads",
            "nav.goals",
            "nav.janitors",
            "nav.explorer",
            "nav.terminal",
            "nav.processes",
            "nav.updates",
            "nav.intentions",
            "nav.dashboards",
            "nav.calls",
            "nav.oracle",
            "nav.meetings",
            "nav.recordings",
            "nav.organization",
        ]
    );

    let footer_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Footer)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(footer_ids, vec!["nav.voice", "nav.settings"]);

    let sidebar_footer: Vec<(&str, &str)> = registry
        .active_sidebar_footer_items()
        .into_iter()
        .map(|item| (item.id, item.sidebar_accessible_id))
        .collect();
    assert_eq!(
        sidebar_footer,
        vec![
            ("nav.updates", "sidebar-updates"),
            ("nav.settings", "sidebar-settings"),
        ]
    );

    let workspace_menu: Vec<(&str, &str)> = registry
        .active_workspace_menu_items()
        .into_iter()
        .map(|item| (item.id, item.sidebar_accessible_id))
        .collect();
    assert_eq!(
        workspace_menu,
        vec![
            ("nav.artifacts", "workspace-menu-artifacts"),
            ("nav.uploads", "workspace-menu-uploads"),
            ("nav.intentions", "workspace-menu-intentions"),
            ("nav.dashboards", "workspace-menu-dashboards"),
            ("nav.calls", "workspace-menu-calls"),
            ("nav.oracle", "workspace-menu-oracle"),
            ("nav.meetings", "workspace-menu-meetings"),
            ("nav.recordings", "workspace-menu-recordings"),
            ("nav.organization", "workspace-menu-organization"),
            ("nav.goals", "workspace-menu-goals"),
            ("nav.janitors", "workspace-menu-janitors"),
            ("nav.explorer", "workspace-menu-explorer"),
            ("nav.terminal", "workspace-menu-terminal"),
            ("nav.processes", "workspace-menu-processes"),
        ]
    );

    for cmd in [
        "chats",
        "artifacts-library",
        "settings",
        "updates",
        "next-attention",
        "intentions",
        "dashboards",
        "organization",
        "talk",
        "mute",
        "split-right",
    ] {
        assert!(
            registry.is_command_allowed(cmd),
            "command {cmd} should be allowed in full preset"
        );
    }
    assert!(registry.inactive_command_ids().is_empty());
    assert!(registry.is_settings_section_allowed("VOICE & AUDIO"));
    assert!(registry.is_settings_section_allowed("NOTIFICATIONS"));
    assert!(registry.has_data_requirement(FeatureDataRequirement::ArtifactsFeed));
    assert!(registry.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities));
    assert!(registry.has_data_requirement(FeatureDataRequirement::VoicePlayback));
    assert!(
        registry
            .active_sse_event_kinds()
            .contains("intention-updated")
    );
    assert!(registry.active_sse_event_kinds().contains("audio"));
    assert!(registry.is_sse_event_allowed("audio"));
    assert!(registry.is_sse_event_allowed("intention-updated"));
    assert!(registry.is_sse_event_allowed("dashboard-updated"));
    assert!(registry.is_sse_event_allowed("future-additive-event"));
    assert!(registry.active_artifact_kinds().contains("dashboard"));
}

#[test]
fn standard_preset_activates_baseline_features_only() {
    let mut registry = DesktopFeatureRegistry::from_catalog();
    let mut settings = Settings::in_memory();
    prefs::set_text(&mut settings, "modulespreset", "standard").unwrap();

    registry.reconcile_for_settings(&settings, None, &[]);
    assert_eq!(
        registry.active_count(),
        ModulePreset::Standard.modules().len()
    );

    let primary_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Primary)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        primary_ids,
        vec![
            "nav.chats",
            "nav.search",
            "nav.artifacts",
            "nav.uploads",
            "nav.explorer",
            "nav.terminal",
            "nav.processes",
            "nav.updates",
            "nav.organization",
        ]
    );

    let footer_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Footer)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(footer_ids, vec!["nav.settings"]);

    let sidebar_ids: Vec<&str> = registry
        .active_sidebar_footer_items()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(sidebar_ids, vec!["nav.updates", "nav.settings"]);

    let workspace_ids: Vec<&str> = registry
        .active_workspace_menu_items()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        workspace_ids,
        vec![
            "nav.artifacts",
            "nav.uploads",
            "nav.organization",
            "nav.explorer",
            "nav.terminal",
            "nav.processes"
        ]
    );

    for allowed in [
        "chats",
        "artifacts-library",
        "settings",
        "updates",
        "next-attention",
        "organization",
    ] {
        assert!(
            registry.is_command_allowed(allowed),
            "{allowed} should be allowed in standard"
        );
    }
    for blocked in [
        "goals",
        "janitors",
        "intentions",
        "dashboards",
        "talk",
        "mute",
    ] {
        assert!(
            !registry.is_command_allowed(blocked),
            "{blocked} should be blocked in standard"
        );
        assert!(registry.inactive_command_ids().contains(blocked));
    }

    assert!(registry.is_settings_section_allowed("NOTIFICATIONS"));
    assert!(!registry.is_settings_section_allowed("VOICE & AUDIO"));
    assert!(registry.has_data_requirement(FeatureDataRequirement::ArtifactsFeed));
    assert!(!registry.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities));
    assert!(!registry.has_data_requirement(FeatureDataRequirement::VoicePlayback));
}

#[test]
fn minimal_preset_keeps_only_core_and_cannot_disable_core_modules() {
    let mut registry = DesktopFeatureRegistry::from_catalog();
    let mut settings = Settings::in_memory();
    prefs::set_text(&mut settings, "modulespreset", "minimal").unwrap();

    registry.reconcile_for_settings(&settings, None, &[]);
    assert_eq!(registry.active_count(), ClarpModule::CORE.len());

    // Passing an empty set must still retain all always-on core modules.
    let delta = registry.reconcile(&HashSet::new());
    assert!(
        !delta.changed(),
        "empty reconcile after minimal must be a strict no-op"
    );
    for &core in ClarpModule::CORE {
        assert!(
            registry.is_feature_active(core),
            "core module {core:?} must stay active"
        );
    }

    let primary_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Primary)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        primary_ids,
        vec![
            "nav.chats",
            "nav.search",
            "nav.artifacts",
            "nav.uploads",
            "nav.explorer",
            "nav.terminal",
            "nav.processes"
        ]
    );

    let footer_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Footer)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(footer_ids, vec!["nav.settings"]);

    let sidebar_ids: Vec<&str> = registry
        .active_sidebar_footer_items()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(sidebar_ids, vec!["nav.settings"]);

    let workspace_ids: Vec<&str> = registry
        .active_workspace_menu_items()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        workspace_ids,
        vec![
            "nav.artifacts",
            "nav.uploads",
            "nav.explorer",
            "nav.terminal",
            "nav.processes"
        ]
    );

    assert_eq!(registry.fallback_surface("chats"), None);
    assert_eq!(registry.fallback_surface("artifacts"), None);
    assert_eq!(registry.fallback_surface("settings"), None);
    assert_eq!(registry.fallback_surface("updates"), Some("chats"));
    assert_eq!(registry.fallback_surface("intentions"), Some("chats"));
    assert_eq!(registry.fallback_surface("dashboards"), Some("chats"));
    assert_eq!(registry.fallback_surface("organization"), Some("chats"));

    assert!(!registry.has_data_requirement(FeatureDataRequirement::ArtifactsFeed));
    assert!(!registry.is_settings_section_allowed("NOTIFICATIONS"));
    assert!(!registry.is_settings_section_allowed("VOICE & AUDIO"));
    assert!(!registry.is_sse_event_allowed("audio"));
    assert!(!registry.is_sse_event_allowed("tts-error"));
    assert!(!registry.is_sse_event_allowed("artifact-updated"));
    assert!(!registry.is_sse_event_allowed("attention-updated"));
    assert!(!registry.is_sse_event_allowed("notification-settings-changed"));
    assert!(!registry.is_sse_event_allowed("intention-updated"));
    assert!(!registry.is_sse_event_allowed("dashboard-updated"));
    assert!(!registry.is_sse_event_allowed("story-updated"));
    assert!(registry.is_sse_event_allowed("background-job-updated"));
    assert!(registry.is_sse_event_allowed("agent-state"));
    assert!(registry.is_sse_event_allowed("future-additive-event"));
}
