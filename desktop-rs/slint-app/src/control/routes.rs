use super::*;
use crate::{ArtifactsLibraryBridge, commands, settings_view};
use slint::ComponentHandle;

pub(super) fn current(e: &clarp_engine::Engine, w: &AppWindow) -> String {
    let surface = w.get_surface();
    match surface.as_str() {
        "settings" if w.get_settings_query() == "Oracle" => "oracle".into(),
        "chats" if !e.selected_session().is_empty() => format!("chats/{}", e.selected_session()),
        "settings" if !matches!(w.get_settings_category().as_str(), "all" | "") => {
            format!("settings/{}", w.get_settings_category())
        }
        "dashboards" if !e.selected_dashboard_id().is_empty() => {
            format!("dashboards/{}", e.selected_dashboard_id())
        }
        "artifacts" if w.global::<ArtifactsLibraryBridge>().get_filter() == "decisions" => {
            "decisions".into()
        }
        "artifacts" if w.global::<ArtifactsLibraryBridge>().get_query() == "meeting" => {
            "meetings".into()
        }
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

pub(super) fn known(route: &str) -> bool {
    matches!(
        route,
        "settings"
            | "chats"
            | "updates"
            | "oracle"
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
        "libraries" | "decisions" | "meetings" => "artifacts",
        "oracle" => "settings",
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
        "updates" | "recordings" | "uploads" | "intentions" | "dashboards" | "organization"
    ) && !app.features.borrow().is_command_allowed(surface(route))
    {
        return Err("surface unavailable".into());
    }
    Ok(())
}

pub(crate) fn open(app: &Rc<App>, w: &AppWindow, route: &str) -> Result<(), String> {
    validate(app, route)?;
    dismiss(app, w);
    if let Some(session) = route.strip_prefix("chats/") {
        crate::updates_view::open_chat(app, w, session);
        return Ok(());
    }
    if !commands::run(app, w, surface(route)) {
        return Err("surface unavailable".into());
    }
    if let Some(category) = route.strip_prefix("settings/") {
        settings_view::category_chosen(app, w, category)
    }
    if let Some(id) = route.strip_prefix("dashboards/") {
        app.engine.borrow_mut().select_dashboard(id)
    }
    if route == "oracle" {
        settings_view::open_searched(app, w, "Oracle", &[])
    }
    if surface(route) == "artifacts" {
        let b = w.global::<ArtifactsLibraryBridge>();
        b.invoke_set_filter(
            if route == "decisions" {
                "decisions"
            } else {
                "all"
            }
            .into(),
        );
        b.invoke_set_query(if route == "meetings" { "meeting" } else { "" }.into());
    }
    Ok(())
}
