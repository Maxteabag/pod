use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clarp_core::features::{
    DesktopFeatureRegistry, FeatureDataRequirement, FeatureDescriptor, FeatureRegistrar,
    FeatureTeardown, NavPlacement, PodDesktopFeature, catalog,
};
use clarp_core::modules::{ClarpModule, HostModuleManifest, ModulePreset};
use clarp_core::prefs;
use clarp_core::settings::Settings;
use serde_json::json;

#[test]
fn catalog_covers_all_canonical_modules_with_unique_nav_ids() {
    let items = catalog();
    assert_eq!(items.len(), ClarpModule::ALL.len());

    let mut seen_modules = HashSet::new();
    let mut seen_nav_ids = HashSet::new();
    for feat in &items {
        let id = feat.id();
        assert!(seen_modules.insert(id), "duplicate feature for {id:?}");
        let desc = feat.descriptor();
        assert_eq!(desc.id, id);
        assert_eq!(desc.is_core, id.is_core());
        for nav in desc.all_nav_items() {
            assert!(
                seen_nav_ids.insert(nav.id),
                "duplicate nav item id {}",
                nav.id
            );
            assert_eq!(nav.feature, id);
        }
    }
    for &module in ClarpModule::ALL {
        assert!(seen_modules.contains(&module), "missing catalog entry for {module:?}");
    }
}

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
    assert_eq!(
        footer_ids,
        vec!["nav.voice", "nav.settings"]
    );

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
        assert!(registry.is_command_allowed(cmd), "command {cmd} should be allowed in full preset");
    }
    assert!(registry.inactive_command_ids().is_empty());
    assert!(registry.is_settings_section_allowed("VOICE & AUDIO"));
    assert!(registry.is_settings_section_allowed("NOTIFICATIONS"));
    assert!(registry.has_data_requirement(FeatureDataRequirement::ArtifactsFeed));
    assert!(registry.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities));
    assert!(registry.has_data_requirement(FeatureDataRequirement::VoicePlayback));
    assert!(registry.active_sse_event_kinds().contains("intention-updated"));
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
    assert_eq!(registry.active_count(), ModulePreset::Standard.modules().len());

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
    assert_eq!(workspace_ids, vec!["nav.artifacts", "nav.uploads", "nav.organization"]);

    for allowed in ["chats", "artifacts-library", "settings", "updates", "next-attention", "organization"] {
        assert!(registry.is_command_allowed(allowed), "{allowed} should be allowed in standard");
    }
    for blocked in ["intentions", "dashboards", "talk", "mute"] {
        assert!(!registry.is_command_allowed(blocked), "{blocked} should be blocked in standard");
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
    assert!(!delta.changed(), "empty reconcile after minimal must be a strict no-op");
    for &core in ClarpModule::CORE {
        assert!(registry.is_feature_active(core), "core module {core:?} must stay active");
    }

    let primary_ids: Vec<&str> = registry
        .active_nav_items_for(NavPlacement::Primary)
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(primary_ids, vec!["nav.chats", "nav.search", "nav.artifacts", "nav.uploads"]);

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
    assert_eq!(workspace_ids, vec!["nav.artifacts", "nav.uploads"]);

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

#[test]
fn dynamic_reconciliation_when_host_disables_modules_and_multi_host_union() {
    let mut registry = DesktopFeatureRegistry::from_catalog();
    let settings = Settings::in_memory(); // Full client preset

    // 1. Start on legacy host -> full catalog active.
    registry.reconcile_for_settings(&settings, None, &[]);
    assert!(registry.is_feature_active(ClarpModule::Intentions));
    assert!(registry.is_feature_active(ClarpModule::Voice));

    // 2. Host manifest restricts to baseline (updates + notifications only).
    let restricted_host = HostModuleManifest::from_server_info(
        json!({
            "capabilities": { "features": ["module_manifest"] },
            "modules": ["chats", "settings", "core", "updates", "notifications"]
        })
        .as_object()
        .unwrap(),
    );
    let delta = registry.reconcile_for_settings(&settings, Some(&restricted_host), &[&restricted_host]);
    assert!(delta.changed());
    assert!(delta.disabled.contains(&ClarpModule::Intentions));
    assert!(delta.disabled.contains(&ClarpModule::Dashboards));
    assert!(delta.disabled.contains(&ClarpModule::Voice));
    assert!(registry.is_feature_active(ClarpModule::Updates));
    assert!(registry.is_feature_active(ClarpModule::Notifications));
    // Organization talks to standalone pod-org-host and is never gated by personal Host manifest.
    assert!(registry.is_feature_active(ClarpModule::Organization));
    assert!(!registry.is_command_allowed("talk"));
    assert!(!registry.is_command_allowed("intentions"));

    // 3. Reconciling again with the same host is a strict no-op.
    let noop = registry.reconcile_for_settings(&settings, Some(&restricted_host), &[&restricted_host]);
    assert!(!noop.changed());

    // 4. Multi-host: primary host omits updates, peer host supports updates -> Updates remains active.
    let minimal_host = HostModuleManifest::from_server_info(
        json!({
            "capabilities": { "features": ["module_manifest"] },
            "modules": ["chats", "settings", "core"]
        })
        .as_object()
        .unwrap(),
    );
    registry.reconcile_for_settings(
        &settings,
        Some(&minimal_host),
        &[&minimal_host, &restricted_host],
    );
    assert!(
        registry.is_feature_active(ClarpModule::Updates),
        "Updates is cross-host enabled when any connected Host supports it"
    );
    assert!(!registry.is_feature_active(ClarpModule::Notifications));
}

#[test]
fn teardown_runs_in_reverse_registration_order_without_leaks() {
    struct SpyTeardown {
        module: ClarpModule,
        log: Arc<Mutex<Vec<ClarpModule>>>,
    }
    impl FeatureTeardown for SpyTeardown {
        fn teardown(self: Box<Self>) {
            self.log.lock().unwrap().push(self.module);
        }
    }
    struct SpyFeature {
        id: ClarpModule,
        log: Arc<Mutex<Vec<ClarpModule>>>,
    }
    impl PodDesktopFeature for SpyFeature {
        fn id(&self) -> ClarpModule {
            self.id
        }
        fn descriptor(&self) -> FeatureDescriptor {
            FeatureDescriptor {
                id: self.id,
                is_core: self.id.is_core(),
                nav_item: None,
                extra_nav_items: Vec::new(),
                commands: Vec::new(),
                settings_section: None,
                sse_event_kinds: &[],
                artifact_kinds: &[],
                data_requirements: &[],
                cross_host_enabled: false,
            }
        }
        fn register(&self, reg: &mut FeatureRegistrar) -> Box<dyn FeatureTeardown> {
            reg.register_descriptor(&self.descriptor());
            Box::new(SpyTeardown {
                module: self.id,
                log: Arc::clone(&self.log),
            })
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let features: Vec<Box<dyn PodDesktopFeature>> = vec![
        Box::new(SpyFeature { id: ClarpModule::Chats, log: Arc::clone(&log) }),
        Box::new(SpyFeature { id: ClarpModule::Settings, log: Arc::clone(&log) }),
        Box::new(SpyFeature { id: ClarpModule::Core, log: Arc::clone(&log) }),
        Box::new(SpyFeature { id: ClarpModule::Updates, log: Arc::clone(&log) }),
        Box::new(SpyFeature { id: ClarpModule::Stories, log: Arc::clone(&log) }),
    ];
    let mut reg = DesktopFeatureRegistry::new(features);
    assert_eq!(reg.active_count(), 3);

    // Enable Updates then Stories.
    let both: HashSet<ClarpModule> = [ClarpModule::Updates, ClarpModule::Stories].into_iter().collect();
    let d1 = reg.reconcile(&both);
    assert_eq!(d1.enabled, vec![ClarpModule::Updates, ClarpModule::Stories]);
    assert!(d1.disabled.is_empty());

    // Reconcile same set -> zero teardowns.
    let d2 = reg.reconcile(&both);
    assert!(!d2.changed());
    assert!(log.lock().unwrap().is_empty());

    // Disable both -> torn down in reverse registration order (Stories then Updates), core untouched.
    let d3 = reg.reconcile(&HashSet::new());
    assert_eq!(d3.disabled, vec![ClarpModule::Stories, ClarpModule::Updates]);
    assert_eq!(*log.lock().unwrap(), vec![ClarpModule::Stories, ClarpModule::Updates]);
    assert_eq!(reg.active_count(), 3);
}

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

/// Boundary gate (pod-feature-contract.md §7): verifies zero scattered
/// `module_enabled` calls in core Slint UI Rust files outside `composition.rs`
/// and settings, and zero hardcoded per-module visibility flags in `.slint` files.
#[test]
fn boundary_zero_scattered_module_enabled_in_core_ui() {
    let desktop_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let slint_src = desktop_root.join("slint-app/src");
    let slint_ui = desktop_root.join("slint-app/ui");

    let mut rs_files = Vec::new();
    collect_files(&slint_src, "rs", &mut rs_files);
    assert!(rs_files.len() > 20, "expected slint-app/src files");

    let mut violations = Vec::new();
    for path in &rs_files {
        let rel = path
            .strip_prefix(&desktop_root)
            .unwrap_or(path)
            .display()
            .to_string();
        // Allowed locations per pod-feature-contract.md §7:
        // single Boot Composition Root, settings toggle UI, and tests/e2e.
        if rel == "slint-app/src/composition.rs"
            || rel.starts_with("slint-app/src/e2e/")
            || rel == "slint-app/src/settings_view.rs"
            || rel == "slint-app/src/catalogue/settings.rs"
        {
            continue;
        }
        let source = fs::read_to_string(path).expect("read rust source");
        let prod = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for (idx, line) in prod.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            if code.contains("module_enabled") {
                violations.push(format!("{rel}:{}: {}", idx + 1, line.trim()));
            }
        }
    }

    let mut slint_files = Vec::new();
    collect_files(&slint_ui, "slint", &mut slint_files);
    assert!(slint_files.len() > 10, "expected slint-app/ui files");
    let banned_ui_tokens = [
        "show-updates",
        "show-intentions",
        "show-dashboards",
        "show-organization",
        "show-voice",
        "module-updates",
        "module-intentions",
        "module-dashboards",
        "module-organization",
        "module-voice",
    ];
    for path in &slint_files {
        let rel = path
            .strip_prefix(&desktop_root)
            .unwrap_or(path)
            .display()
            .to_string();
        let source = fs::read_to_string(path).expect("read slint source");
        for (idx, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            for token in banned_ui_tokens {
                if code.contains(token) {
                    violations.push(format!("{rel}:{}: forbidden '{token}' in {}", idx + 1, line.trim()));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Zero-if conformance violations found:\n{}",
        violations.join("\n")
    );
}

fn collect_desktop_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if matches!(name, "target" | "tests" | "e2e") {
                continue;
            }
            collect_desktop_sources(&path, out);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("rs" | "slint")) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name == "tests.rs" || name.ends_with("_tests.rs") {
                continue;
            }
            out.push(path);
        }
    }
}

/// Boundary gate: every non-test, non-e2e `.rs` and `.slint` source file across
/// `desktop-rs/{core,net,engine,input,presenter,slint-app,component-lab}` must stay at
/// or below 850 lines to prevent monolithic re-accumulation.
#[test]
fn no_desktop_source_file_exceeds_850_lines() {
    const MAX_LINES: usize = 850;
    let desktop_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = ["core", "net", "engine", "input", "presenter", "slint-app", "component-lab"];

    let mut files = Vec::new();
    for crate_dir in crates {
        collect_desktop_sources(&desktop_root.join(crate_dir), &mut files);
    }
    files.sort();
    assert!(files.len() > 80, "expected desktop-rs source files, found {}", files.len());

    let mut oversized = Vec::new();
    for path in &files {
        let source = fs::read_to_string(path).expect("read desktop source");
        let lines = source.lines().count();
        if lines > MAX_LINES {
            let rel = path
                .strip_prefix(&desktop_root)
                .unwrap_or(path)
                .display()
                .to_string();
            oversized.push(format!("{rel}: {lines} lines (limit {MAX_LINES})"));
        }
    }

    assert!(
        oversized.is_empty(),
        "Desktop source files exceeding {MAX_LINES} lines:\n{}",
        oversized.join("\n")
    );
}

/// Boundary gate: `clarp-presenter` (`desktop-rs/presenter`) MUST remain a
/// pure-Rust, toolkit-free headless layer — it may NEVER depend on `slint`,
/// `slint-build`, `clarp-slint`, or any GUI/windowing/async-runtime crate.
#[test]
fn boundary_presenter_has_zero_slint_or_gui_dependencies() {
    let desktop_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let workspace_toml = fs::read_to_string(desktop_root.join("Cargo.toml"))
        .expect("read desktop-rs/Cargo.toml");
    assert!(
        workspace_toml.contains("\"presenter\""),
        "desktop-rs/Cargo.toml must register \"presenter\" as a workspace member"
    );

    let presenter_toml = fs::read_to_string(desktop_root.join("presenter/Cargo.toml"))
        .expect("read desktop-rs/presenter/Cargo.toml");
    let forbidden_deps = [
        "slint",
        "slint-build",
        "clarp-slint",
        "i-slint-core",
        "i-slint-backend-testing",
        "wry",
        "gtk",
        "rfd",
        "rodio",
        "arboard",
        "ksni",
        "raw-window-handle",
        "tokio",
    ];
    let mut violations = Vec::new();
    for (idx, line) in presenter_toml.lines().enumerate() {
        let code = line.split('#').next().unwrap_or(line).trim();
        let Some((lhs, _)) = code.split_once('=') else {
            continue;
        };
        let dep_name = lhs.trim().trim_matches('"');
        if forbidden_deps.contains(&dep_name) {
            violations.push(format!(
                "presenter/Cargo.toml:{}: forbidden dependency `{dep_name}`",
                idx + 1
            ));
        }
    }
    assert!(
        presenter_toml.contains("clarp-core") && presenter_toml.contains("clarp-engine"),
        "presenter/Cargo.toml must depend on clarp-core and clarp-engine"
    );

    let mut rs_files = Vec::new();
    collect_files(&desktop_root.join("presenter/src"), "rs", &mut rs_files);
    assert!(
        rs_files.len() >= 10,
        "expected >= 10 presenter/src Rust files, found {}",
        rs_files.len()
    );
    for path in &rs_files {
        let rel = path
            .strip_prefix(&desktop_root)
            .unwrap_or(path)
            .display()
            .to_string();
        let source = fs::read_to_string(path).expect("read presenter source");
        for (idx, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            for banned in ["slint::", "use slint", "slint_build", "clarp_slint", "tokio::", "use tokio"] {
                if code.contains(banned) {
                    violations.push(format!(
                        "{rel}:{}: forbidden token `{banned}` in {}",
                        idx + 1,
                        line.trim()
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "clarp-presenter toolkit-isolation violations:\n{}",
        violations.join("\n")
    );
}

/// Boundary gate: `clarp-input` (`desktop-rs/input`) MUST remain a pure-Rust,
/// zero-Slint, zero-GUI, zero-Tokio, zero-Engine crate so keymap tests run headlessly.
#[test]
fn boundary_input_has_zero_slint_or_gui_or_engine_dependencies() {
    let desktop_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let workspace_toml = fs::read_to_string(desktop_root.join("Cargo.toml"))
        .expect("read desktop-rs/Cargo.toml");
    assert!(
        workspace_toml.contains("\"input\""),
        "desktop-rs/Cargo.toml must register \"input\" as a workspace member"
    );

    let input_toml = fs::read_to_string(desktop_root.join("input/Cargo.toml"))
        .expect("read desktop-rs/input/Cargo.toml");
    let forbidden_deps = [
        "slint",
        "slint-build",
        "clarp-slint",
        "clarp-engine",
        "clarp-net",
        "clarp-presenter",
        "i-slint-core",
        "i-slint-backend-testing",
        "wry",
        "gtk",
        "rfd",
        "rodio",
        "arboard",
        "ksni",
        "raw-window-handle",
        "tokio",
    ];
    let mut violations = Vec::new();
    for (idx, line) in input_toml.lines().enumerate() {
        let code = line.split('#').next().unwrap_or(line).trim();
        let Some((lhs, _)) = code.split_once('=') else {
            continue;
        };
        let dep_name = lhs.trim().trim_matches('"');
        if forbidden_deps.contains(&dep_name) {
            violations.push(format!(
                "input/Cargo.toml:{}: forbidden dependency `{dep_name}`",
                idx + 1
            ));
        }
    }
    assert!(
        input_toml.contains("clarp-core"),
        "input/Cargo.toml must depend on clarp-core"
    );

    let mut rs_files = Vec::new();
    collect_files(&desktop_root.join("input/src"), "rs", &mut rs_files);
    assert!(
        rs_files.len() >= 5,
        "expected >= 5 input/src Rust files, found {}",
        rs_files.len()
    );
    for path in &rs_files {
        let rel = path
            .strip_prefix(&desktop_root)
            .unwrap_or(path)
            .display()
            .to_string();
        let source = fs::read_to_string(path).expect("read input source");
        for (idx, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            for banned in [
                "slint::",
                "use slint",
                "slint_build",
                "clarp_slint",
                "clarp_engine",
                "clarp_net",
                "clarp_presenter",
                "tokio::",
                "use tokio",
            ] {
                if code.contains(banned) {
                    violations.push(format!(
                        "{rel}:{}: forbidden token `{banned}` in {}",
                        idx + 1,
                        line.trim()
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "clarp-input toolkit/engine-isolation violations:\n{}",
        violations.join("\n")
    );
}

include!("features/contracts.rs");
