//! Settings row actions (`change`, `reset`, `pick`) and navigation unit tests,
//! split out of `settings_view.rs` to keep every file well under the line budget.

use std::rc::Rc;

use clarp_presenter::settings_layout::scope_for;

use super::{
    HOST_UPDATE, category_chosen, finish_setting, scope_chosen, show, toggle_disclosure,
};
use crate::{App, AppWindow};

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
    if matches!(
        id,
        crate::app_update::CHECK
            | crate::app_update::DOWNLOAD
            | crate::app_update::RESTART
            | crate::app_update::AUTO
    ) {
        if delta == 0 {
            crate::app_update::action(app, window, id);
        }
        return;
    }
    if id == crate::account_view::OVERLAY {
        if delta == 0 {
            crate::account_view::open(app, window);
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
    if matches!(
        id,
        HOST_UPDATE | "host-update-start" | "host-update-copy" | "host-update-auto"
    ) {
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
                let card = clarp_presenter::settings::HostUpdateCard::from_state(
                    engine.host_update(),
                    engine.connected(),
                );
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
        ("number", Some(spec), 0) => crate::look::open_editor(app, window, spec.name),
        (_, _, 0) => setting.change(app, window, 1),
        _ => setting.change(app, window, delta),
    }
    finish_setting(app, window, id);
}

/// Delete on a row: the setting goes back to its default.
pub fn reset(app: &Rc<App>, window: &AppWindow, id: &str, whole_section: bool) {
    let Some(setting) = crate::catalogue::setting(id) else {
        return;
    };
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
    use super::super::{diagnostics_label, next, speech_queue_label};
    use crate::SettingRow;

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
        assert_eq!(
            speech_queue_label(&health).as_deref(),
            Some("0 pending, 0 in flight")
        );
        health.insert("tts_queue".into(), json!({"in_flight":2}));
        assert_eq!(
            speech_queue_label(&health).as_deref(),
            Some("— pending, 2 in flight")
        );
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
