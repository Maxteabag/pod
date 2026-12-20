//! Drive the owner module UI against the contract 257 fake Host.

mod bounds;
mod editors;

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::time::Duration;

use crate::{AppWindow, ModulesBridge};

use super::{Stage, check, click_at, control, rect, requests, run_command, run_stages, shot};

fn item(window: &AppWindow, id: &'static str) -> Option<ElementHandle> {
    ElementQuery::from_root(window)
        .match_predicate(move |item| {
            item.accessible_id().as_deref() == Some(id)
                && item.size().width > 0.
                && item.size().height > 0.
        })
        .find_first()
}

fn click(window: &AppWindow, id: &'static str) -> bool {
    if !bounds::reveal(window, id) {
        return false;
    }
    let Some(item) = item(window, id) else {
        return false;
    };
    let (x, y, w, h) = rect(&item);
    click_at(window, x + w / 2., y + h / 2.);
    true
}

fn settled(elapsed: Duration) -> bool {
    elapsed >= Duration::from_millis(350)
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "open Settings",
            Box::new(|app, window, _| {
                if !app.engine.borrow().connected()
                    || app.engine.borrow().modules().offered.is_none()
                {
                    return false;
                }
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                    app.engine.borrow_mut().set_reading_theme(&theme);
                    crate::pump();
                }
                run_command(window, "settings");
                true
            }),
        ),
        (
            "Connected Host tab",
            Box::new(|_, window, _| click(window, "settings-connected-host")),
        ),
        (
            "Modules tab",
            Box::new(|_, window, _| click(window, "settings-category:modules")),
        ),
    ];
    if std::env::var("CLARP_TEST_MODULE_CATALOGUE").as_deref() == Ok("256") {
        stages.push((
            "older Host fallback",
            Box::new(|_, window, _| {
                let Some(note) = item(window, "modules-notice") else {
                    return false;
                };
                check(
                    note.accessible_label()
                        .is_some_and(|text| text.contains("does not offer a module catalogue")),
                    "older Host displays its catalogue fallback",
                );
                check(
                    requests("GET", "/modules").is_empty(),
                    "older Host receives no module requests",
                );
                check(
                    item(window, "module-installation").is_none(),
                    "older Host presents no installation button",
                );
                true
            }),
        ));
        stages.push((
            "upgrade and reconnect",
            Box::new(|_, _, _| {
                check(
                    control("/__control/module-contract", &json!({"contract": 257})).is_ok(),
                    "fixture upgrades to module catalogue contract 257",
                );
                check(
                    control("/__control/outage", &json!({"seconds": 0.2})).is_ok(),
                    "fixture restarts its event stream",
                );
                true
            }),
        ));
        stages.push((
            "load the catalogue without reopening Modules",
            Box::new(|app, window, _| {
                let bridge = window.global::<ModulesBridge>();
                if bridge.get_busy() || bridge.get_catalogue().row_count() < 9 {
                    return false;
                }
                check(
                    app.engine.borrow().modules().offered == Some(true),
                    "the existing Desktop session accepts the new module capability",
                );
                check(
                    requests("GET", "/server-info").len() >= 2
                        && requests("GET", "/modules").len() == 1,
                    "the reconnect re-reads capabilities and loads the catalogue once",
                );
                true
            }),
        ));
        run_stages(stages);
        return;
    }
    let overview_shot = out.clone();
    let compact_shot = out.clone();
    let keeper_shot = out.clone();
    let policy_shot = out.clone();
    let editor_shot = out.clone();
    let actions_shot = out.clone();
    let verification: Vec<Stage> = vec![
        (
            "load module overview",
            Box::new(move |_, window: &AppWindow, elapsed| {
                let bridge = window.global::<ModulesBridge>();
                if !settled(elapsed) || bridge.get_busy() || bridge.get_catalogue().row_count() < 9
                {
                    return false;
                }
                let modules = bridge.get_catalogue();
                check(
                    modules.iter().any(|row| {
                        row.id == "intentions" && row.cost == "0 prompt tokens/turn · 2 janitors"
                    }),
                    "overview shows Intentions' two janitors and zero ordinary-turn tokens",
                );
                check(
                    modules
                        .iter()
                        .any(|row| row.policy == "Required by Northwind")
                        && modules
                            .iter()
                            .any(|row| row.policy == "Blocked by Northwind")
                        && modules.iter().any(|row| row.policy == "Org default"),
                    "all organization policies are labelled",
                );
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                    super::gallery::verify_theme("modules", &theme);
                }
                bounds::summary(window, "intentions");
                shot(&overview_shot, "modules-overview");
                true
            }),
        ),
        (
            "show the longest policy beside its module",
            Box::new(move |_, window, elapsed| {
                if !bounds::required_visible(window) || !settled(elapsed) {
                    return false;
                }
                bounds::summary(window, "goals");
                shot(&policy_shot, "modules-policy");
                true
            }),
        ),
        (
            "open Intentions after scrolling",
            Box::new(|_, window, _| click(window, "module:intentions")),
        ),
        (
            "preinstall Intentions detail",
            Box::new(move |_, window, elapsed| {
                let bridge = window.global::<ModulesBridge>();
                let detail = bridge.get_detail();
                if bridge.get_busy() || detail.summary.id != "intentions" || !settled(elapsed) {
                    return false;
                }
                check(
                    !requests("GET", "/modules/intentions").is_empty(),
                    "detail requests its own manifest",
                );
                check(
                    detail
                        .surfaces
                        .iter()
                        .any(|surface| surface.title.contains("Intentions")),
                    "New UI lists navigation surface before installation",
                );
                check(
                    item(window, "module-hook:capture")
                        .and_then(|item| item.accessible_label())
                        .is_some_and(|label| {
                            label.contains("settled assistant reply")
                                && label.contains("4 s debounce")
                        }),
                    "exact Hook and timing are rendered",
                );
                check(
                    item(window, "module-estimate:capture")
                        .and_then(|item| item.accessible_label())
                        .is_some_and(|label| {
                            label == "Estimated · 1120 tokens/call · 13440 tokens/active agent/day"
                        }),
                    "the accessible estimate preserves the per-call and daily token amounts",
                );
                check(
                    detail.janitors.row_data(0).is_some_and(|row| {
                        row.observed.contains("1068.4 avg tokens")
                            && row
                                .observed
                                .ends_with("5341\u{a0}tokens\u{a0}in\u{a0}24\u{a0}h")
                            && row.runs.row_count() == 2
                    }),
                    "observed usage and recent logs are mapped from the Host",
                );
                check(
                    detail.janitors.row_data(1).is_some_and(|row| {
                        row.observed.replace('\u{a0}', " ")
                            == "Observed · 0 runs · 5 zero-token skips · 0 tokens in 24 h"
                    }),
                    "without an average, keep the real run, skip and token counts",
                );
                check(
                    detail.instruction_cost == "0 tokens/turn"
                        && detail.instructions.row_count() == 0,
                    "Intentions adds zero instruction tokens per turn",
                );
                check(
                    detail.action == "Install",
                    "module is available before installation",
                );
                bounds::card(window);
                shot(&out, "modules-detail");
                true
            }),
        ),
        editors::compact(compact_shot),
        (
            "edit the capture hook after restoring the original size",
            Box::new(|_, window, _| click(window, "module-edit:capture")),
        ),
        (
            "edit janitor controls",
            Box::new(move |_, window, elapsed| {
                let draft = window.global::<ModulesBridge>().get_editor();
                if draft.id != "capture" || !settled(elapsed) {
                    return false;
                }
                check(
                    draft
                        .tiers
                        .iter()
                        .map(|tier| tier.to_string())
                        .collect::<Vec<_>>()
                        == ["Local", "EU"],
                    "tier selector lists the org-approved Local and EU tiers",
                );
                check(
                    draft.lock_model && draft.automatic_routing.contains("clamped"),
                    "editor respects the model lock and explains the residency ceiling",
                );
                bounds::form(window);
                shot(&editor_shot, "modules-editor");
                true
            }),
        ),
        (
            "reach the enabled control",
            Box::new(|_, window, _| click(window, "module-editor-enabled")),
        ),
        (
            "reveal the edited form actions",
            Box::new(move |_, window, elapsed| {
                if !settled(elapsed) || !bounds::reveal(window, "module-editor-save") {
                    return false;
                }
                shot(&actions_shot, "modules-actions");
                true
            }),
        ),
        (
            "save janitor settings",
            Box::new(|_, window, _| click(window, "module-editor-save")),
        ),
        (
            "Customized and reset",
            Box::new(|_, window, _| {
                let bridge = window.global::<ModulesBridge>();
                if bridge.get_busy() || item(window, "module-customized:capture").is_none() {
                    return false;
                }
                let patches = requests("PATCH", "/modules/intentions/janitors/capture");
                check(
                    patches.len() == 1 && patches[0]["body"] == json!({"enabled": false}),
                    "editing enabled sends exactly one sparse PATCH",
                );
                click(window, "module-reset:capture")
            }),
        ),
        (
            "default restored",
            Box::new(|_, window, _| {
                if window.global::<ModulesBridge>().get_busy()
                    || item(window, "module-customized:capture").is_some()
                {
                    return false;
                }
                check(
                    requests("POST", "/modules/intentions/janitors/capture/reset").len() == 1,
                    "Reset sends exactly one POST",
                );
                check(
                    window
                        .global::<ModulesBridge>()
                        .get_detail()
                        .janitors
                        .row_data(0)
                        .is_some_and(|row| row.active),
                    "organization default restored",
                );
                click(window, "module-installation")
            }),
        ),
        (
            "persist install",
            Box::new(|_, window, _| {
                let bridge = window.global::<ModulesBridge>();
                if bridge.get_busy() || bridge.get_detail().action != "Uninstall" {
                    return false;
                }
                check(
                    requests("POST", "/modules/intentions/enable").len() == 1
                        && bridge.get_detail().summary.status == "Restart required to install",
                    "install persists and shows the pending restart",
                );
                click(window, "module-installation")
            }),
        ),
        (
            "persist uninstall",
            Box::new(|_, window, _| {
                let bridge = window.global::<ModulesBridge>();
                if bridge.get_busy() || bridge.get_detail().action != "Install" {
                    return false;
                }
                check(
                    requests("POST", "/modules/intentions/disable").len() == 1
                        && bridge.get_detail().summary.status == "Available",
                    "uninstall removes the pending installation",
                );
                click(window, "modules-overview")
            }),
        ),
        (
            "required module",
            Box::new(|_, window, _| click(window, "module:goals")),
        ),
        (
            "required module is locked",
            Box::new(|_, window, _| locked(window, "goals")),
        ),
        (
            "open Goals settings",
            Box::new(|_, window, _| click(window, "module:goals")),
        ),
        editors::keeper(keeper_shot),
        (
            "back to the module catalogue",
            Box::new(|_, window, _| click(window, "modules-overview")),
        ),
        (
            "blocked module",
            Box::new(|_, window, _| click(window, "module:voice")),
        ),
        (
            "blocked module is locked",
            Box::new(|_, window, _| locked(window, "voice")),
        ),
        (
            "policy writes were prevented",
            Box::new(|_, _, _| {
                check(
                    requests("POST", "/modules/goals/disable").is_empty()
                        && requests("POST", "/modules/voice/enable").is_empty(),
                    "disabled controls emitted no forbidden writes",
                );
                true
            }),
        ),
    ];
    stages.extend(verification);
    run_stages(stages);
}

fn locked(window: &AppWindow, id: &str) -> bool {
    let bridge = window.global::<ModulesBridge>();
    let detail = bridge.get_detail();
    if bridge.get_busy() || detail.summary.id != id {
        return false;
    }
    let Some(button) = item(window, "module-installation") else {
        return false;
    };
    check(
        button.accessible_enabled() == Some(false) && detail.lock_note.contains("Northwind"),
        &format!("{id} has a disabled installation control and named policy"),
    );
    click(window, "module-installation");
    click(window, "modules-overview")
}
