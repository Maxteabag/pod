//! The settings surface (SettingsPanel.qml): what it lists, and what
//! changing a row does. Preferences go to the Slint app's settings under
//! the Qt controller's keys.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use clarp_core::tr;
use clarp_presenter::settings_layout::{
    self, SCOPE_CLIENT, SettingPlacement, SettingScope, disclosure_copy, disclosure_detail,
    disclosures_for_section, placement_for, scope_for, section_in_scope_category,
    sections_for_scope,
};
use serde_json::Value;
use slint::Model;

use crate::{App, AppWindow, SettingRow};

thread_local! {
    /// Expanded Settings disclosure IDs for the current visit (all collapsed by default).
    static EXPANDED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Whether `disclosure_id` is currently expanded on the Settings page.
pub fn is_disclosure_expanded(disclosure_id: &str) -> bool {
    EXPANDED.with(|set| set.borrow().contains(disclosure_id))
}

/// Toggles a Settings disclosure group and returns its new expanded state.
pub fn toggle_disclosure(disclosure_id: &str) -> bool {
    EXPANDED.with(|set| {
        let mut set = set.borrow_mut();
        if !set.remove(disclosure_id) {
            set.insert(disclosure_id.to_owned());
            true
        } else {
            false
        }
    })
}

/// Collapses all Settings disclosures back to their Day-1 defaults.
pub fn collapse_all_disclosures() {
    EXPANDED.with(|set| set.borrow_mut().clear());
}

fn disclosure_row(
    disclosure_id: &str,
    count: usize,
    expanded: bool,
    scope: SettingScope,
) -> SettingRow {
    let (label, description) = disclosure_copy(disclosure_id);
    SettingRow {
        kind: "disclosure".into(),
        id: disclosure_id.into(),
        label: label.into(),
        description: description.into(),
        detail: disclosure_detail(disclosure_id, count, expanded).into(),
        on: expanded,
        scope: scope.wire().into(),
        scope_label: scope.badge_label().into(),
        ..SettingRow::default()
    }
}

/// A section's title row; `name` is the section's English name, shown in the app's language.
fn section(name: &str) -> SettingRow {
    SettingRow { kind: "section".into(), id: String::new().into(), label: crate::catalogue::section_title(name).into(), ..SettingRow::default() }
}
fn info(label: &str, detail: &str, scope: SettingScope) -> SettingRow {
    SettingRow {
        kind: "info".into(),
        id: String::new().into(),
        label: label.into(),
        detail: detail.into(),
        scope: scope.wire().into(),
        scope_label: scope.badge_label().into(),
        ..SettingRow::default()
    }
}

/// A registered setting as a row: its label, description and value.
fn row(app: &App, setting: &crate::catalogue::Setting, scope: SettingScope) -> SettingRow {
    let kind = setting.kind();
    let row = SettingRow {
        kind: kind.into(),
        id: setting.id().into(),
        sample: if setting.id() == "reading-theme" {
            crate::catalogue::themes::sample(&setting.current(app))
        } else {
            Default::default()
        },
        label: setting.label(app).into(),
        description: setting.description(app).into(),
        detail: if kind == "toggle" { String::new() } else { setting.value(app) }.into(),
        on: setting.on(app),
        scope: scope.wire().into(),
        scope_label: scope.badge_label().into(),
        ..SettingRow::default()
    };
    match crate::look::pref_of(setting.id()) {
        Some(spec) => with_pref(app, row, spec),
        None => row,
    }
}

/// A preference row shows whether it differs from the default, with a
/// swatch and a readability warning for colors.
fn with_pref(app: &App, row: SettingRow, spec: &clarp_core::prefs::Spec) -> SettingRow {
    use clarp_core::prefs::{self, Kind, Scope};
    let engine = app.engine.borrow();
    let settings = engine.settings();
    let theme = prefs::theme_of(settings);
    let value = prefs::current(settings, spec, &theme);
    let file_key = match spec.scope {
        Scope::Global => spec.key.to_owned(),
        Scope::Theme { field } => format!("{}.{theme}.{field}", spec.key),
    };
    let changed = !prefs::is_default(settings, spec, &theme);
    let (kind, warning) = match spec.kind {
        Kind::Color { role } => ("color".to_owned(), if changed { prefs::readability_warnings(settings, &theme, role).into_iter().next().unwrap_or_default() } else { String::new() }),
        Kind::Text { .. } => ("text".to_owned(), String::new()),
        _ => (row.kind.to_string(), String::new()),
    };
    SettingRow {
        kind: kind.into(),
        key: format!("{} · {file_key}", spec.name).into(),
        changed,
        swatch: value.as_str().and_then(crate::view::color).unwrap_or_default(),
        warning: warning.into(),
        ..row
    }
}

mod changelog;

const HOST_UPDATE: &str = "host-software-update";

fn host_update_row(app: &App) -> Option<SettingRow> {
    let engine = app.engine.borrow();
    let state = engine.host_update();
    if !state.supported {
        return None;
    }
    let card = clarp_presenter::settings::HostUpdateCard::from_state(state, engine.connected());
    Some(SettingRow {
        kind: HOST_UPDATE.into(),
        id: HOST_UPDATE.into(),
        label: tr!("Software Update").into(),
        scope: SettingScope::Host.wire().into(),
        scope_label: SettingScope::Host.badge_label().into(),
        software_update: crate::SoftwareUpdateCardData {
            current: card.current.into(),
            release: card.release.into(),
            message: card.message.into(),
            command: card.command.into(),
            available: state.update_available,
            checking: state.checking,
            updating: state.updating,
            can_check: card.can_check,
            show_update: card.show_update,
            show_auto_update: state.can_update_in_app && state.auto_update.is_some(),
            auto_update: state.auto_update.unwrap_or_default(),
            can_auto_update: engine.connected() && !state.checking && !state.saving_auto_update,
            can_update: card.can_update,
            restart_ready: false,
        },
        ..SettingRow::default()
    })
}

// Older Hosts return a status string without the explicit readiness flag.
fn diagnostics_label(health: &clarp_core::json::Object, loading: bool) -> String {
    if loading {
        // i18n: Settings > Host status, diagnostics are loading
        return tr!("Loading…");
    }
    let ready = health.get("ready").and_then(Value::as_bool).or_else(|| {
        match health.get("status")?.as_str()? {
            "ok" => Some(true),
            "error" | "failed" | "degraded" => Some(false),
            _ => None,
        }
    });
    match ready {
        // i18n: Settings > Host status, diagnostics passed
        Some(true) => tr!("Ready"),
        // i18n: Settings > Host status, diagnostics found an issue
        Some(false) => tr!("Needs attention"),
        // i18n: Settings > Host status, no diagnostics result was reported
        None => tr!("Not available"),
    }
}

fn speech_queue_label(health: &clarp_core::json::Object) -> Option<String> {
    let queue = health.get("tts_queue")?.as_object()?;
    let count = |key: &str| queue.get(key).and_then(Value::as_u64);
    let pending = count("pending");
    let active = count("in_flight");
    if pending.is_none() && active.is_none() {
        return None;
    }
    let shown = |n: Option<u64>| n.map_or_else(|| "—".to_owned(), |n| n.to_string());
    // i18n: Settings > Host status, jobs waiting and jobs being spoken
    Some(tr!("{0} pending · {1} in flight", shown(pending), shown(active)))
}

/// What a section shows below its settings: the Host's status, the keys, versions.
fn information(app: &App, section: &str, scope: SettingScope) -> Vec<SettingRow> {
    let engine = app.engine.borrow();
    match (section, scope) {
        ("EXPERIMENTS", SettingScope::Client) => vec![info(
            &narrator_level_description(engine.narrator_level_description()),
            &engine.narrator_status(),
            SettingScope::Client,
        )],
        ("MANAGED ORGANIZATION", SettingScope::Host) if engine.is_managed_host() => {
            let org = engine
                .managed_org_name()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| engine.server_name());
            let mut rows = vec![
                // i18n: Settings > Connected Host, information row label for the Host's operating mode (noun phrase)
                info(&tr!("Host mode"), &tr!("Managed"), SettingScope::Host),
                // i18n: Settings > Connected Host, information row label naming the organization that manages this Host (noun)
                info(&tr!("Organization"), org, SettingScope::Host),
            ];
            let profiles = engine.routing_profiles();
            if profiles.is_empty() {
                rows.push(info(
                    // i18n: Settings > Connected Host, information row label for active model routing profiles (noun phrase)
                    &tr!("Routing profiles"),
                    // i18n: Settings > Connected Host, value when a Managed Host uses the organization's default routing profile
                    &tr!("Organization default"),
                    SettingScope::Host,
                ));
            } else {
                for p in profiles {
                    let mut tags = Vec::new();
                    if p.default {
                        // i18n: Settings > Connected Host, tag marking the default routing profile (adjective)
                        tags.push(tr!("Default"));
                    }
                    if p.local_only {
                        // i18n: Settings > Connected Host, tag marking a local-only routing profile (adjective)
                        tags.push(tr!("Local"));
                    }
                    let detail = match (p.description.is_empty(), tags.is_empty()) {
                        (false, false) => format!("{} · {}", p.description, tags.join(" · ")),
                        (false, true) => p.description.clone(),
                        (true, false) => tags.join(" · "),
                        (true, true) => p.id.clone(),
                    };
                    rows.push(info(&p.label, &detail, SettingScope::Host));
                }
            }
            rows
        }
        ("HOST STATUS", SettingScope::Host) if !engine.is_managed_host() => {
            let diagnostics = engine.diagnostics_health();
            let transcription = engine.transcription_capabilities();
            let caps = engine.parsed_transcription_capabilities();
            let diagnostics_state = diagnostics_label(diagnostics, engine.host_status_loading());
            let speech = if transcription.get("available").and_then(Value::as_bool) == Some(true) || caps.available {
                // i18n: Settings > Host status, the Speech to text row's value (adjective): the Host can transcribe speech
                tr!("Available")
            } else {
                // i18n: Settings > Host status, the Speech to text row's value (adjective): the Host cannot transcribe speech
                tr!("Unavailable")
            };
            let host_version = if engine.server_version().is_empty() {
                // i18n: Settings > About, the Host version row's value when the Host has not said its version
                tr!("Unknown")
            } else {
                engine.server_version().to_owned()
            };
            let mut rows = vec![
                // i18n: Settings > About, information row label (noun): the version of the Pod Host this window talks to
                info(&tr!("Host version"), &host_version, SettingScope::Host),
                // i18n: Settings > Host status, information row label (noun): the Host's health checks
                info(&tr!("Diagnostics"), &diagnostics_state, SettingScope::Host),
                // i18n: Settings > Host status, information row label (noun): the Host's speech recognition
                info(&tr!("Speech to text"), &speech, SettingScope::Host),
            ];
            if !caps.engine.trim().is_empty() || !caps.default_model.trim().is_empty() {
                let model = clarp_presenter::settings::format_transcription_engine_detail(caps);
                // i18n: Settings > Host status, the active transcription model
                rows.push(info(&tr!("Transcription model"), &model, SettingScope::Host));
            }
            if caps.live_streaming_supported {
                let live_state = if caps.live_streaming_enabled {
                    // i18n: Settings > Host status, the Live transcription row's value when live streaming is enabled
                    tr!("On")
                } else {
                    // i18n: Settings > Host status, the Live transcription row's value when live streaming is disabled
                    tr!("Off")
                };
                // i18n: Settings > Host status, information row label (noun): whether live streaming dictation is active
                rows.push(info(&tr!("Live transcription"), &live_state, SettingScope::Host));
            }
            if let Some(queue) = speech_queue_label(diagnostics) {
                // i18n: Settings > Host status, text-to-speech queue
                rows.push(info(&tr!("TTS queue"), &queue, SettingScope::Host));
            }
            rows
        }
        ("KEYBOARD", SettingScope::Client) => {
            // The keys as the user bound them.
            let overrides = crate::commands::overrides_of(&engine);
            let key = |action: &str| crate::keymap::shown("pane", action, &overrides).unwrap_or_default();
            vec![
                // i18n: Settings > Keyboard, information row label (noun): the key that opens Settings; the value is the key
                info(&tr!("Settings"), &key("settings"), SettingScope::Client),
                info(
                    // i18n: Settings > Keyboard, information row label (an action): the keys that move around the settings page
                    &tr!("Navigate settings"),
                    // i18n: Settings > Keyboard, the keys that move around the settings page; key names stay as they are, "search" and "default" say what / and Delete do
                    &tr!("Up/Down / Tab · Home / End · / search · Delete default"),
                    SettingScope::Client,
                ),
                // i18n: Settings > Keyboard, information row label (an action); the value is the key that opens the agent's CLI in a terminal
                info(&tr!("Open agent terminal"), &key("agent-terminal"), SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (an action); the value is the key that starts one of your idle contacts
                info(&tr!("Start idle contact"), &key("new-contact"), SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (an action); the value is the key that shows or hides the sidebar
                info(&tr!("Show / hide sidebar"), &key("sidebar"), SettingScope::Client),
                // i18n: Settings > Keyboard, the shortcut to show only the active chat transcript
                info(&tr!("Zen reading mode"), &key("toggle-zen-reading"), SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (an action); the value is the keys that move between panes
                info(&tr!("Move between panes"), "Ctrl+Alt+Arrow", SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (actions); the value is the keys that split a pane to the right or down
                info(&tr!("Split right / down"), "Ctrl+Alt+V / S", SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (actions: zoom a pane, close it, make panes the same size); the value is the keys
                info(&tr!("Zoom / close / balance"), "Ctrl+Alt+Z / X / =", SettingScope::Client),
                // i18n: Settings > Keyboard, information row label (an action, verb): the key that queues a message to send after the running turn
                info(&tr!("Queue message"), "Ctrl+Enter", SettingScope::Client),
            ]
        }
        (s, SettingScope::Host) if s == crate::catalogue::lanes::SECTION => {
            crate::catalogue::lanes::information(app)
                .iter()
                .map(|(label, detail)| info(label, detail, SettingScope::Host))
                .collect()
        }
        ("ABOUT", SettingScope::Client) => {
            let version = env!("CARGO_PKG_VERSION");
            let build = crate::app_update::short_sha(crate::app_update::BUILD_SHA);
            // i18n: Settings > About, the desktop app's version; {} is the version number.
            let mut detail = tr!("Pod Desktop {}", version);
            if !build.is_empty() {
                detail.push_str(&format!(" · {build}"));
            }
            if let Some(update) = crate::app_update::row(engine.settings().boolean(crate::app_update::AUTO_SETTING, true)) {
                vec![update, changelog::row()]
            } else {
                vec![
                    // i18n: Settings > About, information row label (noun): this desktop app; the value is its version.
                    info(&tr!("Desktop client"), &detail, SettingScope::Client),
                    changelog::row(),
                ]
            }
        }
        _ => Vec::new(),
    }
}

/// The tool-detail level's description in the app's language
/// (`clarp_core::narrator` keeps it in English).
fn narrator_level_description(english: &str) -> String {
    match english {
        // i18n: Settings > Experiments, the line describing the Tool detail level "Developer"
        "Original tool calls." => tr!("Original tool calls."),
        // i18n: Settings > Experiments, the line describing the Tool detail level "Technical"
        "Actions with commands and paths." => tr!("Actions with commands and paths."),
        // i18n: Settings > Experiments, the line describing the Tool detail level "Balanced"
        "Actions with key technical details." => tr!("Actions with key technical details."),
        // i18n: Settings > Experiments, the line describing the Tool detail level "Plain English"
        "Everyday language, no code or paths." => tr!("Everyday language, no code or paths."),
        // i18n: Settings > Experiments, the line describing the Tool detail level "Grandma"
        "Simple explanations, no technical terms." => tr!("Simple explanations, no technical terms."),
        other => crate::catalogue::local(other),
    }
}

/// Every active setting row across BOTH Client and Host scopes, with all
/// disclosures expanded (used by Ctrl+K command palette and unified search).
pub fn rows(app: &App) -> Vec<SettingRow> {
    let mut all = rows_for_scope(app, SettingScope::Client, "all", true);
    all.extend(rows_for_scope(app, SettingScope::Host, "all", true));
    all
}

/// The Settings page rows for `scope` and `category` with collapsed disclosures respected.
#[allow(dead_code)]
pub fn page_rows(app: &App, scope: SettingScope, category: &str) -> Vec<SettingRow> {
    rows_for_scope(app, scope, category, false)
}

fn ordered_sections(scope: SettingScope) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = sections_for_scope(scope).to_vec();
    for section in crate::catalogue::sections() {
        if !out.contains(&section) {
            out.push(section);
        }
    }
    out
}

fn rows_for_scope(
    app: &App,
    scope: SettingScope,
    category: &str,
    expand_all: bool,
) -> Vec<SettingRow> {
    let settings = crate::catalogue::settings();
    let mut rows = Vec::new();
    if scope == SettingScope::Host && matches!(category, "" | "all")
        && expand_all
    {
        rows.push(SettingRow {
            kind: "action".into(),
            id: "host-modules".into(),
            label: clarp_core::tr!("Modules").into(),
            description: clarp_core::tr!("Installation, agent instructions, and janitor settings").into(),
            scope: scope.wire().into(),
            scope_label: scope.badge_label().into(),
            ..Default::default()
        });
    }
    if scope == SettingScope::Host
        && matches!(category, "" | "all" | "status")
        && let Some(row) = host_update_row(app)
    {
        rows.push(row);
    }
    // The settings file's problems, an export's or import's result (Client-only).
    if scope == SettingScope::Client {
        let notices = crate::look::notices();
        if !notices.is_empty() && section_in_scope_category(scope, "SETTINGS FILE", category) {
            rows.push(section("SETTINGS FILE"));
            rows.extend(notices.iter().map(|line| info(line, "", SettingScope::Client)));
        }
    }

    // Partition visible settings in `scope` into primary rows per section vs
    // collapsed disclosure groups so Day-1 Settings stays focused while search finds all.
    let mut primary_by_section: HashMap<&'static str, Vec<SettingRow>> = HashMap::new();
    let mut collapsed_by_disclosure: HashMap<&'static str, Vec<SettingRow>> = HashMap::new();
    let managed_host = scope == SettingScope::Host && app.engine.borrow().is_managed_host();
    for s in settings.iter() {
        if !app.features.borrow().is_settings_section_allowed(s.section) || !s.is_shown(app) {
            continue;
        }
        let item_scope = scope_for(s.id(), s.section);
        if item_scope != scope {
            continue;
        }
        if managed_host
            && (matches!(s.section, "KEPT PROCESSES" | "HOST STATUS")
                || matches!(
                    s.id(),
                    "orchestrator"
                        | "voice-provider"
                        | "voice-fallback"
                        | "transcription-engine"
                        | "live-transcription"
                        | "tool-explanations"
                ))
        {
            continue;
        }
        match placement_for(s.id(), s.section) {
            SettingPlacement::Omitted => {}
            SettingPlacement::Primary => {
                primary_by_section.entry(s.section).or_default().push(row(app, s, item_scope));
            }
            SettingPlacement::Collapsed(disclosure_id) => {
                collapsed_by_disclosure.entry(disclosure_id).or_default().push(row(app, s, item_scope));
            }
        }
    }
    // Attach KEPT PROCESSES status rows under Host Advanced and EXPERIMENTS
    // narrator status under Chats Advanced so they appear with their controls.
    if scope == SettingScope::Host
        && !managed_host
        && app.features.borrow().is_settings_section_allowed(crate::catalogue::lanes::SECTION)
    {
        let lane_info = information(app, crate::catalogue::lanes::SECTION, SettingScope::Host);
        if !lane_info.is_empty() {
            collapsed_by_disclosure
                .entry(settings_layout::DISCLOSURE_HOST_ADVANCED)
                .or_default()
                .extend(lane_info);
        }
    }
    if scope == SettingScope::Client
        && app.features.borrow().is_settings_section_allowed("EXPERIMENTS")
    {
        let exp_info = information(app, "EXPERIMENTS", SettingScope::Client);
        if !exp_info.is_empty() {
            collapsed_by_disclosure
                .entry(settings_layout::DISCLOSURE_CHATS_ADVANCED)
                .or_default()
                .extend(exp_info);
        }
    }

    for name in ordered_sections(scope) {
        if !section_in_scope_category(scope, name, category) {
            continue;
        }
        if !app.features.borrow().is_settings_section_allowed(name) {
            continue;
        }
        let mut part = primary_by_section.remove(name).unwrap_or_default();
        if scope == SettingScope::Host && name == "SKILLS & TOOLS" {
            part.extend(crate::connectors::host_rows(app));
        }
        if name != "EXPERIMENTS" && name != crate::catalogue::lanes::SECTION {
            part.extend(information(app, name, scope));
        }
        for &disclosure_id in disclosures_for_section(name) {
            let Some(children) = collapsed_by_disclosure.remove(disclosure_id) else {
                continue;
            };
            if children.is_empty() {
                continue;
            }
            if expand_all {
                part.extend(children);
            } else {
                let expanded = is_disclosure_expanded(disclosure_id);
                let actionable_count = children.iter().filter(|r| actionable(r)).count().max(children.len());
                part.push(disclosure_row(disclosure_id, actionable_count, expanded, scope));
                if expanded {
                    part.extend(children);
                }
            }
        }
        if !part.is_empty() {
            rows.push(section(name));
            rows.extend(part);
        }
    }
    rows
}

/// The rows matching the search, best first and without section titles;
/// all of them when there is none. The switcher's matcher ranks them.
pub fn filter(rows: Vec<SettingRow>, query: &str) -> Vec<SettingRow> {
    if query.trim().is_empty() {
        return rows;
    }
    // Settings before the information rows (the keys listed under KEYBOARD).
    // A line under a group (indented: Kept processes' per-tool lines) is
    // found by its group's title too, so "cold" shows the group's lines,
    // not its title row alone.
    let mut group = String::new();
    let mut scored: Vec<(bool, u32, usize, SettingRow)> = rows
        .into_iter()
        .filter(|row| row.kind != "section" && row.kind != "disclosure")
        .filter_map(|row| {
            let line = row.kind == "info" && row.label.starts_with(crate::catalogue::lanes::TOOL_INDENT);
            if !line {
                group = if row.kind == "info" { row.label.to_string() } else { String::new() };
            }
            let entry = crate::catalogue::find(&row.id);
            let aliases = if row.id == HOST_UPDATE {
                &["update", "software update", "Host version", "release"][..]
            } else if row.id == crate::app_update::CHECK {
                &["desktop update", "check for updates", "desktop build"][..]
            } else if row.id == changelog::ID {
                &["changelog", "what’s new", "release notes"][..]
            } else if row.id.starts_with("connector:") {
                &["connectors", "MCP", "OAuth"][..]
            } else {
                entry.map_or(&[][..], |e| e.aliases)
            };
            let words = if line { format!("{} {} {group}", row.description, row.detail) } else { format!("{} {}", row.description, row.detail) };
            // Found by its words in the app's language, and by its English ones too.
            let english = entry.filter(|_| clarp_core::i18n::current() != "en").and_then(|e| crate::catalogue::score(query, e.label, e.aliases, &format!("{} {}", e.description, row.detail)));
            let score = crate::catalogue::score(query, &row.label, aliases, &words).max(english)?;
            Some((actionable(&row), score, crate::catalogue::order(&row.id), row))
        })
        .collect();
    // A typo is forgiven while nothing matches as typed.
    let typed = crate::catalogue::as_typed(query);
    if scored.iter().any(|s| s.1 >= typed) {
        scored.retain(|s| s.1 >= typed);
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    scored.into_iter().map(|(.., row)| row).collect()
}

/// The application and isolated Settings windows navigate the same model.
pub(crate) fn wire_navigation(window: &AppWindow) {
    use slint::ComponentHandle;
    let settings_window = window.as_weak();
    window.on_next_setting(move |at, step| {
        settings_window.upgrade().map_or(at, |w| {
            next(&w.get_setting_rows(), at, step)
        })
    });
}

/// Skip every intervening section and help line. Some categories have
/// more than a screenful of reference text between two controls.
fn next(rows: &impl Model<Data = SettingRow>, from: i32, step: i32) -> i32 {
    let direction = step.signum();
    if direction == 0 {
        return from;
    }
    let mut cursor = from;
    while let Some(at) = cursor.checked_add(direction)
        && let Ok(index) = usize::try_from(at)
        && let Some(row) = rows.row_data(index)
    {
        if actionable(&row) {
            return at;
        }
        cursor = at;
    }
    from
}

fn actionable(row: &SettingRow) -> bool {
    row.kind != "section" && row.kind != "info"
}

/// Shows the rows again (a setting, the scope/category, the search or the
/// Host status changed), the current row kept by its id.
pub fn show(app: &App, window: &AppWindow) {
    if window.get_surface() != "settings" {
        return;
    }
    {
        let engine = app.engine.borrow();
        window.set_settings_host_label(engine.server_name().into());
    }
    crate::connectors::sync_host(app, false);
    let before = window.get_setting_rows().row_data(window.get_setting_current().max(0) as usize).map(|r| r.id.to_string()).unwrap_or_default();
    let query = window.get_settings_query();
    let searching = !query.trim().is_empty();
    let rows = if crate::modules_view::visible(window) || crate::pulse_lab_view::visible(window) {
        Vec::new()
    } else if searching {
        filter(rows(app), &query)
    } else {
        let scope = SettingScope::from_wire(&window.get_settings_scope());
        let category = window.get_settings_category().to_string();
        rows_for_scope(app, scope, &category, false)
    };
    let current = rows
        .iter()
        .position(|r| !before.is_empty() && r.id == before.as_str())
        .or_else(|| rows.iter().position(actionable))
        .map_or(-1, |i| i as i32);
    crate::model_sync::sync_model_rc(&window.get_setting_rows(), rows, |m| window.set_setting_rows(m));
    window.set_setting_current(current);
}

/// Opens the surface on its first actionable row (This Computer scope) and asks the Host how it is.
pub fn open(app: &App, window: &AppWindow) {
    collapse_all_disclosures();
    window.set_surface("settings".into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    window.set_settings_scope(SCOPE_CLIENT.into());
    window.set_settings_query("".into());
    window.set_settings_category("all".into());
    crate::connectors::sync_host(app, true);
    app.engine.borrow_mut().load_host_status();
    app.engine.borrow_mut().load_lane_settings();
    show(app, window);
    crate::motion::sync(app, window);
    window.invoke_focus_settings();
    watch_pressure();
}

pub(crate) fn open_desktop_update(app: &App, window: &AppWindow) {
    open(app, window);
    category_chosen(app, window, "client");
    let rows = window.get_setting_rows();
    if let Some(index) = rows.iter().position(|row| row.id == crate::app_update::CHECK) {
        window.set_setting_current(index as i32);
    }
}

/// Opens the surface searched for `query`, at the first of `ids` it lists
/// (a popup's Settings: "notifications"). The search brings far rows to the
/// top, where a long page would not scroll a row it has not drawn yet;
/// Escape in the list shows the whole page again.
pub fn open_searched(app: &App, window: &AppWindow, query: &str, ids: &[&str]) {
    open(app, window);
    window.set_settings_query(query.into());
    window.set_setting_current(-1);
    show(app, window);
    let rows = window.get_setting_rows();
    if let Some(at) = ids.iter().find_map(|id| rows.iter().position(|r| r.id == *id)) {
        window.set_setting_current(at as i32);
    }
}

thread_local! {
    static PRESSURE_READ: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// How often the page reads the live lanes and cold starts again while it is
/// open: the event never carries them.
const PRESSURE_EVERY: Duration = Duration::from_secs(15);

/// While the page is open on a Host that says which processes live
/// (`lanes_live`), reads them again now and then; stops once the page is
/// left.
fn watch_pressure() {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, PRESSURE_EVERY, || {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
        if window.get_surface() != "settings" {
            PRESSURE_READ.with(|t| t.borrow_mut().take());
            return;
        }
        if app.engine.borrow().lane_live_offered() {
            app.engine.borrow_mut().load_lane_settings();
            crate::pump_now(&app);
        }
        crate::modules_view::poll(&app, &window);
        crate::pulse_lab_view::poll(&app, &window);
    });
    PRESSURE_READ.with(|t| *t.borrow_mut() = Some(timer));
}

/// Top-level scope tab chosen ("client" = This Computer, "host" = Connected Host).
pub fn scope_chosen(app: &App, window: &AppWindow, scope: &str) {
    let normalized = SettingScope::from_wire(scope).wire();
    window.set_settings_scope(normalized.into());
    if !window.get_settings_query().is_empty() {
        window.set_settings_query("".into());
    }
    window.set_settings_category("all".into());
    window.set_setting_current(-1);
    show(app, window);
}

/// Category pill clicked in Standard mode.
pub fn category_chosen(app: &App, window: &AppWindow, category: &str) {
    window.set_settings_category(category.into());
    if crate::modules_view::visible(window) {
        crate::modules_view::enter(app, window);
    } else if crate::pulse_lab_view::visible(window) {
        crate::pulse_lab_view::enter(app, window);
    }
    window.set_setting_current(-1);
    show(app, window);
}

/// The search typed (`/` from the list).
pub fn searched(app: &App, window: &AppWindow, query: &str) {
    window.set_settings_query(query.into());
    window.set_setting_current(-1);
    show(app, window);
}

/// Down or Enter in the search: the keyboard goes to the best match.
pub fn to_results(app: &App, window: &AppWindow) {
    window.set_setting_current(-1);
    show(app, window);
    window.invoke_focus_settings();
}

/// Escape in the search: it empties and the whole page comes back.
pub fn cancel_search(app: &App, window: &AppWindow) {
    window.set_settings_query("".into());
    window.set_settings_category("all".into());
    show(app, window);
    window.invoke_focus_settings();
}

/// A choice's options: `(value, label, description, current)`.
pub fn choices(app: &App, id: &str) -> Vec<(String, String, String, bool)> {
    let Some(setting) = crate::catalogue::setting(id) else { return Vec::new() };
    let now = setting.current(app);
    setting
        .options(app)
        .into_iter()
        .map(|option| {
            let current = option.value == now;
            (option.value, option.label, option.description, current)
        })
        .collect()
}

// These controls already refresh through Preferences. A forced conversation
// update would reproject every pane even when all clocks are hidden.
fn finish_setting(app: &Rc<App>, window: &AppWindow, id: &str) {
    if !matches!(id, "timestamps" | "timeformat" | "windowopacity") {
        crate::pump_now(app);
        show(app, window);
    }
}

/// Chooses `value` for the choice `id` (the switcher's picker).
pub fn pick(app: &Rc<App>, window: &AppWindow, id: &str, value: &str) {
    match crate::catalogue::setting(id) {
        Some(setting) if setting.apply(app, window, value) => {}
        _ => eprintln!("clarp-slint: {id} has no choice {value}"),
    }
    finish_setting(app, window, id);
}

/// Presets presented by the switcher within the Settings page.
pub(crate) fn has_preset_picker(id: &str) -> bool {
    matches!(id, "reading-theme" | "windowopacity")
}

/// Space/Enter or click (delta 0), or Left/Right on a row.
pub fn change(app: &Rc<App>, window: &AppWindow, id: &str, delta: i32) {
    if matches!(id, crate::app_update::CHECK | crate::app_update::DOWNLOAD | crate::app_update::RESTART | crate::app_update::AUTO) {
        if delta == 0 {
            crate::app_update::action(app, window, id);
        }
        return;
    }
    if id == "host-modules" {
        if delta == 0 {
            scope_chosen(app, window, "host");
            category_chosen(app, window, "modules");
        }
        return;
    }
    if matches!(id, HOST_UPDATE | "host-update-start" | "host-update-copy" | "host-update-auto") {
        if delta != 0 {
            return;
        }
        match id {
            HOST_UPDATE => app.engine.borrow_mut().check_host_update(),
            "host-update-start" => app.engine.borrow_mut().start_host_update(),
            "host-update-auto" => {
                let mut engine = app.engine.borrow_mut();
                if let Some(enabled) = engine.host_update().auto_update {
                    engine.set_host_auto_update(!enabled);
                }
            }
            _ => {
                let engine = app.engine.borrow();
                let card = clarp_presenter::settings::HostUpdateCard::from_state(engine.host_update(), engine.connected());
                if !card.command.is_empty()
                    && let Err(error) = crate::platform::clipboard::copy(card.command)
                {
                    eprintln!("clarp-slint: could not copy the Host update command: {error}");
                }
            }
        }
        crate::pump_now(app);
        return;
    }
    if id.starts_with("connector:") {
        if delta == 0 || id.contains(":policy:") {
            crate::connectors::host_action(app, window, id);
        }
        return;
    }
    // Browse the full collection on Enter or click. Arrows still apply
    // the previous or next value immediately, without opening a modal.
    if has_preset_picker(id) && delta == 0 {
        crate::commands::open_picker(app, window, id);
        return;
    }
    if id.starts_with("disclosure:") {
        toggle_disclosure(id);
        show(app, window);
        return;
    }
    let Some(setting) = crate::catalogue::setting(id) else {
        eprintln!("clarp-slint: unknown setting {id}");
        return;
    };
    match (setting.kind(), crate::look::pref_of(id), delta) {
        // Enter on a number: type it in the value editor.
        ("number", Some(spec), 0) => crate::look::open_editor(app, window, spec.name),
        // Enter: a switch flips, a choice steps, an action runs.
        (_, _, 0) => setting.change(app, window, 1),
        // Left/Right (a number steps from where it is).
        _ => setting.change(app, window, delta),
    }
    finish_setting(app, window, id);
}

/// Delete on a row: the setting goes back to its default.
pub fn reset(app: &Rc<App>, window: &AppWindow, id: &str, whole_section: bool) {
    let Some(setting) = crate::catalogue::setting(id) else { return };
    if whole_section {
        let scope = scope_for(setting.id(), setting.section);
        crate::catalogue::reset_section_in_scope(app, window, setting.section, scope);
        crate::pump_now(app);
        show(app, window);
        return;
    }
    if !setting.reset(app, window) {
        eprintln!("clarp-slint: {id} has no default to go back to");
    }
    finish_setting(app, window, id);
}

#[cfg(test)]
mod navigation {
    use super::*;

    #[test]
    fn host_status_distinguishes_missing_values_from_failures_and_zeros() {
        use serde_json::json;
        clarp_core::i18n::set_current("en");
        let mut health = clarp_core::json::Object::new();
        assert_eq!(diagnostics_label(&health, false), "Not available");
        health.insert("status".into(), json!("ok"));
        assert_eq!(diagnostics_label(&health, false), "Ready");
        health.insert("ready".into(), json!(false));
        assert_eq!(diagnostics_label(&health, false), "Needs attention");
        assert_eq!(diagnostics_label(&health, true), "Loading…");
        assert!(speech_queue_label(&health).is_none());
        health.insert("tts_queue".into(), json!({"pending":0,"in_flight":0}));
        assert_eq!(speech_queue_label(&health).as_deref(), Some("0 pending · 0 in flight"));
        health.insert("tts_queue".into(), json!({"in_flight":2}));
        assert_eq!(speech_queue_label(&health).as_deref(), Some("— pending · 2 in flight"));
    }

    #[test]
    fn keys_cross_long_reference_sections_in_both_directions() {
        let rows = slint::VecModel::from(
            (0..13)
                .map(|i| SettingRow {
                    kind: match i {
                        0 => "toggle",
                        12 => "disclosure",
                        1 => "section",
                        _ => "info",
                    }
                    .into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        );
        assert_eq!(next(&rows, -1, 1), 0);
        assert_eq!(next(&rows, 0, 1), 12);
        assert_eq!(next(&rows, 12, -1), 0);
        assert_eq!(next(&rows, 13, -1), 12);
        assert_eq!(next(&rows, 12, 1), 12);
        assert_eq!(next(&rows, 0, -1), 0);
    }
}
