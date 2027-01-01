//! Which page of Settings shows: its scope, its category, and the ones kept
//! for the next visit.

use clarp_presenter::settings_layout::{self, SCOPE_CLIENT, SettingScope};
use slint::{ComponentHandle, Model};

use super::{collapse_all_disclosures, show, watch_pressure};
use crate::{App, AppWindow};

/// Lists the current scope's categories. The Host may stop offering the
/// page that is open; the scope's whole page takes its place.
pub(super) fn sync_categories(window: &AppWindow) {
    let scope = SettingScope::from_wire(&window.get_settings_scope());
    let mut categories = settings_layout::categories(
        scope,
        window.global::<crate::PulseLabBridge>().get_offered(),
        window.global::<crate::ProviderBridge>().get_offered(),
    );
    if scope.wire() == "host" && window.global::<crate::ProviderBridge>().get_accounts_offered() {
        categories.push(("accounts", "Accounts".to_string()));
    }
    let category = window.get_settings_category();
    let index = categories
        .iter()
        .position(|(id, _)| *id == category.as_str())
        .unwrap_or_else(|| {
            window.set_settings_category("all".into());
            0
        });
    let labels = categories.iter().map(|(_, label)| label);
    crate::model_sync::sync_strings(&window.get_settings_category_labels(), labels, |m| {
        window.set_settings_category_labels(m)
    });
    let entries = categories
        .into_iter()
        .map(|(id, label)| crate::NavEntry {
            id: id.into(),
            label: label.into(),
            heading: false,
            hidden: false,
        })
        .collect();
    crate::model_sync::sync_model_rc(&window.get_settings_categories(), entries, |m| {
        window.set_settings_categories(m)
    });
    window.set_settings_category_index(index as i32);
}

const LAST_SCOPE: &str = "settings/scope";
const LAST_CATEGORY: &str = "settings/category";

/// Keeps the page the reader chose, for the next time Settings opens.
pub fn remember_page(app: &App, window: &AppWindow) {
    let mut engine = app.engine.borrow_mut();
    let settings = engine.settings_mut();
    settings.set(LAST_SCOPE, window.get_settings_scope().to_string());
    settings.set(LAST_CATEGORY, window.get_settings_category().to_string());
}

/// Opens the surface on the page it last showed and asks the Host how it is.
pub fn open(app: &App, window: &AppWindow) {
    let (scope, category) = {
        let engine = app.engine.borrow();
        let settings = engine.settings();
        (
            settings.string(LAST_SCOPE, SCOPE_CLIENT),
            settings.string(LAST_CATEGORY, "all"),
        )
    };
    open_at(app, window, SettingScope::from_wire(&scope), &category);
}

fn open_at(app: &App, window: &AppWindow, scope: SettingScope, category: &str) {
    collapse_all_disclosures();
    window.set_surface("settings".into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    window.set_settings_scope(scope.wire().into());
    window.set_settings_query("".into());
    crate::connectors::sync_host(app, true);
    app.engine.borrow_mut().load_host_status();
    app.engine.borrow_mut().load_lane_settings();
    if category == "activity" {
        crate::control::menu::prime(app, true);
    }
    category_chosen(app, window, category);
    crate::motion::sync(app, window);
    window.invoke_focus_settings();
    watch_pressure();
}

/// Shows `category` in the scope that lists it, this computer's first.
pub fn open_category(app: &App, window: &AppWindow, category: &str) {
    let local = settings_layout::categories(SettingScope::Client, false, false);
    let scope = if local.iter().any(|(id, _)| *id == category) {
        SettingScope::Client
    } else {
        SettingScope::Host
    };
    window.set_settings_scope(scope.wire().into());
    category_chosen(app, window, category);
}

pub(crate) fn open_desktop_update(app: &App, window: &AppWindow) {
    open_at(app, window, SettingScope::Client, "client");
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
    open_at(app, window, SettingScope::Client, "all");
    window.set_settings_query(query.into());
    window.set_setting_current(-1);
    show(app, window);
    let rows = window.get_setting_rows();
    if let Some(at) = ids.iter().find_map(|id| rows.iter().position(|r| r.id == *id)) {
        window.set_setting_current(at as i32);
    }
}

/// Scope chosen ("client" = This Computer, "host" = Connected Host).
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

/// Opens one category of the current scope; a search in progress ends.
pub fn category_chosen(app: &App, window: &AppWindow, category: &str) {
    window.set_settings_query("".into());
    window.set_settings_category(category.into());
    sync_categories(window);
    if crate::modules_view::visible(window) {
        crate::modules_view::enter(app, window);
    } else if crate::pulse_lab_view::visible(window) {
        crate::pulse_lab_view::enter(app, window);
    } else if crate::provider_view::accounts_visible(window) {
        app.engine.borrow_mut().account_action("refresh","","","");
        crate::provider_view::show(app,window);
    } else if crate::provider_view::visible(window) {
        crate::provider_view::enter(app, window);
    }
    window.set_setting_current(-1);
    show(app, window);
}
