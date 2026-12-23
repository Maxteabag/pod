use super::*;
use crate::{NavBridge, RailItem};
use clarp_core::features::DesktopFeatureRegistry;
use slint::ComponentHandle;

pub const KEY: &str = "control/menubar";

/// Extracts the dashboard ID from either `dashboard:<id>` or `dashboards/<id>`.
pub(crate) fn dashboard_id(id: &str) -> Option<&str> {
    id.strip_prefix("dashboard:")
        .or_else(|| id.strip_prefix("dashboards/"))
        .filter(|s| !s.is_empty())
}

fn canonical_tab_id(id: &str) -> String {
    match dashboard_id(id) {
        Some(dash) => format!("dashboard:{dash}"),
        None => id.to_owned(),
    }
}

pub(super) fn read(app: &App) -> Value {
    if let Some(v) = app.engine.borrow().settings().get(KEY) {
        return v.clone();
    }
    let registry = app.features.borrow();
    let tabs = registry
        .active_nav_items()
        .iter()
        .map(|s| s.action.target())
        .collect::<Vec<_>>();
    json!({"tabs":tabs,"pinned_dashboards":[]})
}

pub(super) fn change(mut menu: Value, action: &str, p: &Value) -> Result<Value, String> {
    match action {
        "menubar.set" | "menubar.reorder" => {
            menu["tabs"] = p["tabs"].clone();
            if let Some(pins) = p.get("pinned_dashboards") {
                menu["pinned_dashboards"] = pins.clone()
            }
        }
        "menubar.add" | "menubar.remove" | "menubar.pin_dashboard" | "menubar.unpin_dashboard" => {
            let pin = action.ends_with("_dashboard");
            let key = if pin { "pinned_dashboards" } else { "tabs" };
            let id = field(p, if pin { "dashboard_id" } else { "tab" })?;
            if pin {
                let route = format!("dashboards/{id}");
                let prefixed = format!("dashboard:{id}");
                if let Some(tabs) = menu["tabs"].as_array_mut() {
                    tabs.retain(|v| v != &route && v != &prefixed);
                }
            }
            let list = menu[key].as_array_mut().ok_or("missing list")?;
            list.retain(|s| s != id);
            if matches!(action, "menubar.add" | "menubar.pin_dashboard") {
                let index = p["index"]
                    .as_u64()
                    .map_or(list.len(), |n| (n as usize).min(list.len()));
                list.insert(index, json!(id));
            }
        }
        _ => return Err("unknown menubar action".into()),
    }
    Ok(menu)
}

pub fn validate(menu: &Value) -> Result<(), String> {
    for (key, values) in menu.as_object().ok_or("invalid menu")? {
        if !matches!(key.as_str(), "tabs" | "pinned_dashboards") {
            return Err("unknown menu key".into());
        }
        let list = values.as_array().ok_or("expected array")?;
        let mut seen = Vec::with_capacity(list.len());
        for v in list {
            let id = v.as_str().filter(|v| !v.is_empty()).ok_or("empty tab")?;
            let norm = if key == "tabs" { canonical_tab_id(id) } else { id.to_owned() };
            if seen.contains(&norm) {
                return Err("duplicate menu item".into());
            }
            seen.push(norm);
            if key == "tabs"
                && dashboard_id(id).is_none()
                && !routes::known(id)
                && !EXTRA.iter().any(|t| t.0 == id)
                && !matches!(
                    id,
                    "toggle-artifacts"
                        | "mute"
                        | "sidebar"
                        | "switcher"
                        | "search-messages"
                        | "agent-search"
                        | "shortcut-bar"
                )
            {
                return Err(format!("unknown tab {id}"));
            }
        }
    }
    Ok(())
}

// Stored ID, icon, localized label, explanation, required surface.
type Extra = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
const EXTRA: &[Extra] = &[
    (
        "decisions",
        "decisions",
        "Decisions",
        "Pending and snoozed decisions in Updates",
        "updates",
    ),
    (
        "questions",
        "questions",
        "Q&A",
        "Open questions and answers in Intentions",
        "intentions",
    ),
    (
        "goals",
        "goals",
        "Goals & plans",
        "Plans and goal history in Artifacts",
        "artifacts",
    ),
    (
        "jobs",
        "jobs",
        "Jobs",
        "Background jobs in Updates",
        "updates",
    ),
    (
        "processes",
        "processes",
        "Processes",
        "Inspect jobs and helpers for the open agent or all agents",
        "updates",
    ),
    (
        "list-unread",
        "unread",
        "Unread",
        "Chats with unread messages",
        "chats",
    ),
    (
        "list-archive",
        "archive",
        "Archived",
        "Browse and restore archived agents",
        "chats",
    ),
    (
        "summon",
        "summon",
        "Quick Summon",
        "Send a prompt without leaving this page",
        "chats",
    ),
    (
        "agent-terminal",
        "terminal",
        "Terminal",
        "Open the current agent’s CLI on its Host",
        "chats",
    ),
    (
        "janitors",
        "janitors",
        "Modules & janitors",
        "Manage modules and their janitors on the connected Host",
        "settings",
    ),
    (
        "list-working",
        "working",
        "Working",
        "Agents currently working",
        "chats",
    ),
    (
        "list-needs-you",
        "needs",
        "Needs you",
        "Chats waiting for a response",
        "chats",
    ),
    (
        "list-snoozed",
        "snoozed",
        "Snoozed",
        "Chats set aside for later",
        "chats",
    ),
    (
        "list-rooms",
        "rooms",
        "Rooms",
        "Conversations between agents",
        "chats",
    ),
    (
        "recent-agents",
        "recent",
        "Recent agents",
        "Switch to a recent conversation",
        "chats",
    ),
    (
        "switcher",
        "switcher",
        "Command palette",
        "Find commands and agents",
        "chats",
    ),
    (
        "new",
        "new",
        "New chat",
        "Choose a provider and start a chat",
        "chats",
    ),
];

/// The extra tiles to offer now. One that shares its ID with a feature's own
/// rail item only stands in for it while that feature is off.
fn extras(registry: &DesktopFeatureRegistry) -> impl Iterator<Item = &'static Extra> {
    EXTRA.iter().filter(|tile| {
        let mut own = registry.active_nav_items().iter();
        registry.is_surface_active(tile.4) && !own.any(|spec| spec.action.target() == tile.0)
    })
}

fn description(action: &str) -> &'static str {
    match action {
        "chats" => "Return to your conversations",
        "search-messages" => "Find messages across chats",
        "artifacts" => "Browse reports, plans, files and media",
        "uploads" => "Browse uploaded files",
        "updates" => "Stories, decisions, jobs and recent artifacts",
        "intentions" => "Track requests, answers and evidence",
        "dashboards" => "Open custom Host dashboards",
        "recordings" => "Browse and play captured audio",
        "organization" => "View members and teams",
        "mute" => "Toggle spoken replies",
        "settings" => "Change local and Host preferences",
        _ => "Open this feature",
    }
}

fn order(menu: &Value, choices: &[crate::ActivityTile]) -> Vec<String> {
    let mut ids = Vec::new();
    for key in ["tabs", "pinned_dashboards"] {
        for value in menu[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let id = if key == "tabs" {
                canonical_tab_id(value)
            } else if !value.is_empty() {
                format!("dashboard:{value}")
            } else {
                continue;
            };
            if choices.iter().any(|tile| tile.id == id.as_str()) && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

fn unavailable_dashboards(menu: &Value, choices: &[crate::ActivityTile]) -> Vec<String> {
    let mut ids = Vec::new();
    for key in ["tabs", "pinned_dashboards"] {
        for value in menu[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let Some(dash) = (if key == "tabs" {
                dashboard_id(value)
            } else {
                (!value.is_empty()).then_some(value)
            }) else {
                continue;
            };
            let id = format!("dashboard:{dash}");
            if !choices.iter().any(|tile| tile.id == id.as_str()) && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

// Fetch badge inputs once on connection, and discover dashboard choices when
// the editor opens. Subsequent changes arrive on the normal subscriptions.
pub(crate) fn prime(app: &App, editor: bool) {
    let registry = app.features.borrow();
    let mut engine = app.engine.borrow_mut();
    if !engine.connected() {
        return;
    }
    let menu = engine.settings().get(KEY);
    let pinned = menu.is_some_and(|m| {
        m["pinned_dashboards"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
            || m["tabs"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str().and_then(dashboard_id).is_some())
            })
    });
    if (editor || pinned)
        && registry.is_surface_active("dashboards")
        && !engine.dashboards_loading()
        && engine.dashboards().is_empty()
    {
        engine.load_dashboards();
    }
    if !editor && registry.is_surface_active("intentions") && !engine.intentions_loading() {
        engine.load_intentions();
    }
}

pub(crate) fn sync(app: &App, w: &AppWindow) {
    use crate::{ActivityTile, catalogue::local, model_sync::sync_model_rc};
    use clarp_core::features::NavPlacement;
    let registry = app.features.borrow();
    let engine = app.engine.borrow();
    let menu = engine.settings().get(KEY).cloned().unwrap_or_default();
    let mut choices = Vec::new();
    let mut items = Vec::new();
    let mut defaults = Vec::new();
    let mut footer = Vec::new();
    for spec in registry.active_nav_items() {
        let key = spec.action.target();
        let item = crate::composition::to_rail_item(spec, false);
        if spec.placement == NavPlacement::Footer {
            footer.push(item.clone());
        }
        defaults.push(key.to_owned());
        choices.push(ActivityTile {
            id: key.into(),
            icon: spec.icon.into(),
            name: local(spec.sidebar_label).into(),
            description: local(description(key)).into(),
        });
        items.push(item);
    }
    let mut add = |id: &str, icon: &str, name: &str, desc: &str, action: String| {
        choices.push(ActivityTile {
            id: id.into(),
            icon: icon.into(),
            name: name.into(),
            description: desc.into(),
        });
        let badge = match id {
            "decisions" => "attention",
            "questions" => "questions",
            "jobs" => "jobs",
            "list-unread" => "unread",
            "list-archive" => "archive",
            "list-working" => "working",
            "list-needs-you" => "needs",
            "list-snoozed" => "snoozed",
            _ => "",
        };
        items.push(RailItem {
            id: id.into(),
            icon_key: icon.into(),
            tip: name.into(),
            action: action.into(),
            action_kind: "command".into(),
            accessible_id: format!("rail-{id}").into(),
            badge_kind: badge.into(),
            ..Default::default()
        });
    };
    for &(key, icon, name, desc, _) in extras(&registry) {
        if key != "agent-terminal" || !engine.is_managed_session(engine.selected_session()) {
            let action = match key {
                "questions" | "decisions" | "jobs" | "summon" | "janitors" | "goals"
                | "processes" => format!("activity/{key}"),
                _ => key.to_owned(),
            };
            add(key, icon, &local(name), &local(desc), action);
        }
    }
    // Existing control clients can also pin specific routes and utility commands.
    for id in menu["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if matches!(
            id,
            "toggle-artifacts" | "sidebar" | "agent-search" | "shortcut-bar" | "libraries"
        ) || id.starts_with("settings/")
            || id.starts_with("chats/")
        {
            let action = if routes::known(id) {
                format!("nav/{id}")
            } else {
                id.to_owned()
            };
            add(id, "sidebar", id, &local("Navigation shortcut"), action);
        }
    }
    if registry.is_surface_active("dashboards") {
        for dash in engine.dashboards().iter().filter(|d| !d.id.is_empty()) {
            let key = format!("dashboard:{}", dash.id);
            let icon = clarp_presenter::dashboards::rail_icon_key(&dash.id, &dash.icon);
            let title = if dash.title.is_empty() {
                &dash.id
            } else {
                &dash.title
            };
            let desc = if dash.subtitle.is_empty() {
                local("Open this Host dashboard")
            } else {
                dash.subtitle.clone()
            };
            choices.push(ActivityTile {
                id: key.as_str().into(),
                icon: icon.into(),
                name: title.into(),
                description: desc.into(),
            });
            items.push(RailItem {
                id: key.into(),
                icon_key: icon.into(),
                tip: title.into(),
                action: format!("nav/dashboards/{}", dash.id).into(),
                action_kind: "command".into(),
                accessible_id: format!("rail-dashboard-{}", dash.id).into(),
                badge_kind: "".into(),
                badge: engine.dashboard_badge_count(&dash.id) as i32,
                selected: false,
            });
        }
    }
    let mut ids = order(&menu, &choices);
    let unavailable = unavailable_dashboards(&menu, &choices);
    let custom = !ids.is_empty() || !unavailable.is_empty();
    if !custom {
        ids = defaults;
    }
    let mut primary = Vec::new();
    let mut pinned = Vec::new();
    for id in &ids {
        let Some(i) = choices.iter().position(|t| t.id == id.as_str()) else {
            continue;
        };
        pinned.push(choices.remove(i));
        let item = items.remove(i);
        if custom || !footer.iter().any(|f| f.id == item.id) {
            primary.push(item);
        }
    }
    for id in unavailable {
        let name = dashboard_id(&id).unwrap_or(&id).to_owned();
        pinned.push(ActivityTile {
            id: id.into(),
            icon: "dashboards".into(),
            name: name.into(),
            description: local("Unavailable on this Host").into(),
        });
    }
    if custom {
        footer.clear();
    }
    let (available_dashboards, available): (Vec<_>, Vec<_>) = choices
        .into_iter()
        .partition(|tile| dashboard_id(tile.id.as_str()).is_some());
    let b = w.global::<NavBridge>();
    sync_model_rc(&b.get_pinned(), pinned, |m| b.set_pinned(m));
    sync_model_rc(&b.get_available(), available, |m| b.set_available(m));
    sync_model_rc(
        &b.get_available_dashboards(),
        available_dashboards,
        |m| b.set_available_dashboards(m),
    );
    if sync_model_rc(&b.get_primary_items(), primary, |m| b.set_primary_items(m)) {
        b.set_revision(b.get_revision().wrapping_add(1));
    }
    sync_model_rc(&b.get_footer_items(), footer, |m| b.set_footer_items(m));
}

pub(crate) fn edit(app: &App, w: &AppWindow, op: &str, id: &str) {
    let bridge = w.global::<NavBridge>();
    let mut tabs: Vec<_> = bridge
        .get_pinned()
        .iter()
        .map(|t| t.id.to_string())
        .collect();
    match op {
        "reset" => tabs.clear(),
        "pin"
            if bridge.get_available().iter().any(|t| t.id == id)
                || bridge.get_available_dashboards().iter().any(|t| t.id == id) =>
        {
            tabs.push(id.to_owned())
        }
        _ => {
            let Some(i) = tabs.iter().position(|t| t == id) else {
                return;
            };
            match op {
                "up" if i > 0 => tabs.swap(i, i - 1),
                "down" if i + 1 < tabs.len() => tabs.swap(i, i + 1),
                "remove" => {
                    tabs.remove(i);
                }
                _ => return,
            }
        }
    }
    {
        let mut e = app.engine.borrow_mut();
        if tabs.is_empty() {
            e.settings_mut().remove(KEY);
        } else {
            e.settings_mut()
                .set(KEY, json!({"tabs":tabs,"pinned_dashboards":[]}));
        }
        e.settings_mut().set("appearance/navRail", true);
    }
    w.set_nav_rail_visible(true);
    sync(app, w);
}

pub(crate) fn activate(app: &Rc<App>, w: &AppWindow, id: &str) -> bool {
    let Some(tile) = EXTRA.iter().find(|t| t.0 == id) else {
        return false;
    };
    if !app.features.borrow().is_surface_active(tile.4) {
        return false;
    }
    match id {
        "questions" =>
            crate::intentions_view::open_questions(app, w),
        "jobs" | "decisions" => crate::updates_view::open_filtered(app, w, id),
        "goals" => {
            crate::artifacts_library_view::open(app, w);
            let b = w.global::<crate::ArtifactsLibraryBridge>();
            b.invoke_set_query("".into());
            b.invoke_set_filter("plans".into());
        }
        "summon" => crate::quick_summon::open(app, w, None, false),
        "processes" => {
            if app.engine.borrow().selected_session().is_empty() {
                crate::updates_view::open(app, w);
            }
            crate::processes_view::toggle(app, w);
        }
        "janitors" => {
            crate::settings_view::open(app, w);
            crate::settings_view::scope_chosen(app, w, "host");
            crate::settings_view::category_chosen(app, w, "modules");
        }
        _ => return false,
    }
    crate::pump_now(app);
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorder_preserves_pins_and_insert_moves_without_duplicates() {
        let base = json!({"tabs":["chats","settings"],"pinned_dashboards":[]});
        let a = change(base, "menubar.add", &json!({"index":0,"tab":"settings"})).unwrap();
        assert_eq!(a["tabs"], json!(["settings", "chats"]));
        let b = change(a, "menubar.pin_dashboard", &json!({"dashboard_id":"fleet"})).unwrap();
        let c = change(b, "menubar.reorder", &json!({"tabs":["chats","oracle"]})).unwrap();
        assert_eq!(c["pinned_dashboards"], json!(["fleet"]));
        assert!(validate(&c).is_ok());
        assert!(validate(&json!({"tabs":["chats","chats"]})).is_err());
    }

    #[test]
    fn the_activity_bar_offers_each_feature_once() {
        let mut registry = DesktopFeatureRegistry::from_catalog();
        let all = registry.descriptors().map(|d| d.id).collect();
        for modules in [all, Default::default()] {
            registry.reconcile(&modules);
            let rail = registry.active_nav_items().iter();
            let rail = rail.map(|s| (s.action.target(), s.sidebar_label));
            let offered: Vec<_> = rail.chain(extras(&registry).map(|t| (t.0, t.2))).collect();
            for (id, name) in &offered {
                let same = offered
                    .iter()
                    .filter(|(other, label)| other == id || label == name);
                assert_eq!(same.count(), 1, "{id} ({name}) is offered more than once");
            }
            let has = |id| offered.iter().any(|(other, _)| *other == id);
            assert!(has("goals") && has("janitors") && has("processes"));
            assert_eq!(has("oracle"), !modules.is_empty());
        }
    }

    #[test]
    fn stored_order_keeps_known_unique_ids_and_legacy_dashboard_pins() {
        let choices = ["chats", "questions", "dashboard:fleet"].map(|id| crate::ActivityTile {
            id: id.into(),
            ..Default::default()
        });
        let menu = json!({"tabs":["questions","unknown","questions","chats"],"pinned_dashboards":["fleet"]});
        assert_eq!(
            order(&menu, &choices),
            ["questions", "chats", "dashboard:fleet"]
        );
        assert!(order(&json!({"tabs":["removed"]}), &choices).is_empty());
        assert!(order(&Value::Null, &choices).is_empty());
        for tile in EXTRA {
            assert!(validate(&json!({"tabs":[tile.0]})).is_ok());
        }
    }

    #[test]
    fn custom_dashboard_pin_reorder_and_unpin_builtins_work_cleanly() {
        let choices = [
            "chats",
            "intentions",
            "goals",
            "updates",
            "dashboard:pulse-briefing",
        ]
        .map(|id| crate::ActivityTile {
            id: id.into(),
            ..Default::default()
        });

        // Pinning custom dashboard via `dashboard:<id>` persists and validates.
        let pinned = json!({
            "tabs": ["chats", "dashboard:pulse-briefing", "updates"],
            "pinned_dashboards": []
        });
        assert!(validate(&pinned).is_ok());
        assert_eq!(
            order(&pinned, &choices),
            ["chats", "dashboard:pulse-briefing", "updates"]
        );

        // Equivalent `dashboard:<id>` and `dashboards/<id>` reject duplicates.
        assert!(
            validate(&json!({
                "tabs": ["dashboard:pulse-briefing", "dashboards/pulse-briefing"],
                "pinned_dashboards": []
            }))
            .is_err()
        );

        // Reordering custom dashboard first while unpinning Intentions & Goals works cleanly.
        let reordered = change(
            pinned,
            "menubar.reorder",
            &json!({"tabs": ["dashboard:pulse-briefing", "chats"]}),
        )
        .unwrap();
        assert!(validate(&reordered).is_ok());
        assert_eq!(
            order(&reordered, &choices),
            ["dashboard:pulse-briefing", "chats"]
        );

        // Unavailable pinned dashboard on another Host is omitted from rail order
        // but preserved in unavailable_dashboards for Settings persistence.
        let other_host_choices = ["chats", "updates"].map(|id| crate::ActivityTile {
            id: id.into(),
            ..Default::default()
        });
        assert_eq!(order(&reordered, &other_host_choices), ["chats"]);
        assert_eq!(
            unavailable_dashboards(&reordered, &other_host_choices),
            ["dashboard:pulse-briefing"]
        );
    }
}
