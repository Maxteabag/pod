use super::*;
use crate::{ArtifactsLibraryBridge, commands, settings_view};
use slint::ComponentHandle;

pub(super) fn current(e: &clarp_engine::Engine, w: &AppWindow) -> String {
    let surface = w.get_surface();
    match surface.as_str() {
        "chats" if !e.selected_session().is_empty() => format!("chats/{}", e.selected_session()),
        "settings" if !matches!(w.get_settings_category().as_str(), "all" | "") => {
            format!("settings/{}", w.get_settings_category())
        }
        "dashboards" if !e.selected_dashboard_id().is_empty() => {
            format!("dashboards/{}", e.selected_dashboard_id())
        }
        "updates" if w.global::<crate::NavBridge>().get_update_filter() == "decisions" => "decisions".into(),
        _ => surface.to_string(),
    }
}

pub(super) fn dismiss(app: &Rc<App>, w: &AppWindow) {
    if w.get_switcher_open() {
        commands::close_switcher(app, w, None)
    }
    if !w.get_overlay().is_empty() {
        commands::close_overlay(app, w)
    }
    if !w.global::<crate::ChatMenu>().get_open().is_empty() {
        crate::chat_menu::close(w)
    }
    w.global::<crate::RowMenu>().invoke_dismiss();
}

/// Closes all that lies over the page. What a dialog was opened over is there
/// again once it closes, and goes as well.
pub(crate) fn clear(app: &Rc<App>, w: &AppWindow) {
    let mut before = None;
    while before.as_ref() != Some(&w.get_overlay()) {
        before = Some(w.get_overlay());
        dismiss(app, w);
    }
}

pub(super) fn known(route: &str) -> bool {
    matches!(
        route,
        "settings"
            | "chats"
            | "updates"
            | "calls" | "oracle"
            | "meetings"
            | "dashboards"
            | "libraries"
            | "goals" | "janitors" | "terminal" | "processes" | "explorer"
            | "decisions"
            | "artifacts"
            | "recordings" | "uploads" | "intentions"
            | "organization"
    ) || matches!(route.split_once('/'),Some(("chats"|"settings"|"dashboards",id)) if !id.is_empty())
}

fn surface(route: &str) -> &str {
    match route.split('/').next().unwrap_or_default() {
        "libraries" => "artifacts",
        // Questions and decisions live in Updates, never in Artifacts.
        "decisions" => "updates",
        other => other,
    }
}

pub(super) fn validate(app: &App, route: &str) -> Result<(), String> {
    if route.is_empty() {
        return Ok(());
    }
    if !known(route) {
        return Err("unknown route".into());
    }
    if matches!(
        surface(route),
        "updates" | "calls" | "meetings" | "oracle" | "recordings" | "uploads" | "intentions" | "dashboards" | "organization"
    ) && !app.features.borrow().is_command_allowed(surface(route))
    {
        return Err("surface unavailable".into());
    }
    Ok(())
}

pub(crate) fn open(app: &Rc<App>, w: &AppWindow, route: &str) -> Result<(), String> {
    validate(app, route)?;
    clear(app, w);
    if route == "decisions" {
        crate::updates_view::open_filtered(app, w, route);
        return Ok(());
    }
    if let Some(session) = route.strip_prefix("chats/") {
        crate::updates_view::open_chat(app, w, session);
        return Ok(());
    }
    if let Some(id) = route.strip_prefix("dashboards/") {
        crate::dashboards_view::open_standalone(app, w, id);
        return Ok(());
    }
    if !commands::run(app, w, surface(route)) {
        return Err("surface unavailable".into());
    }
    if let Some(category) = route.strip_prefix("settings/") {
        settings_view::open_category(app, w, category);
    }
    if surface(route) == "artifacts" {
        let b = w.global::<ArtifactsLibraryBridge>();
        // A plain "artifacts" link keeps the kind chosen last.
        b.invoke_set_query("".into());
    }
    Ok(())
}
