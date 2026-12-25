//! Exercise software updates through the Settings controls and a fixture Host.
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::time::Duration;

use crate::{AppWindow, headless};

use super::{
    Rect, Stage, check, click_at, control, labelled, posts, rect, requests, run_command,
    run_stages, shot,
};

const PATH: &str = "/server-update";
const AUTO_UPDATE: &str = "host-update-auto";
const UPDATE: &str = "host-update-start";
const SIDEBAR_TOGGLE: &str = "rail-sidebar-toggle";
const RELEASE: &str = "82a0bbf199e4";

fn element(window: &AppWindow, id: &'static str) -> Option<ElementHandle> {
    ElementQuery::from_root(window)
        .match_predicate(move |item| {
            item.accessible_id().as_deref() == Some(id)
                && item.size().width > 0.0
                && item.size().height > 0.0
        })
        .find_first()
}

fn click(window: &AppWindow, item: &ElementHandle) {
    let (x, y, w, h) = rect(item);
    click_at(window, x + w / 2.0, y + h / 2.0);
}

fn selection_mark(window: &AppWindow, (x, y, _, height): Rect) -> bool {
    let scale = window.window().scale_factor();
    let accent = window.global::<crate::Palette>().get_accent();
    headless::frame_rgb()
        .get_pixel_checked(
            ((x + 1.) * scale) as u32,
            ((y + height / 2.) * scale) as u32,
        )
        .is_some_and(|pixel| {
            pixel[0].abs_diff(accent.red()) <= 12
                && pixel[1].abs_diff(accent.green()) <= 12
                && pixel[2].abs_diff(accent.blue()) <= 12
        })
}

pub(super) fn run(out: String) {
    let light = out.clone();
    let [pick_host_menu, pick_host] = super::pick_scope(true);
    let stages: Vec<Stage> = vec![
        (
            "automatic status and rail badge",
            Box::new(|app, window, _| {
                let Some(rail) = element(window, "rail-settings") else {
                    return false;
                };
                if rail.accessible_value().as_deref() != Some("1") {
                    return false;
                }
                check(
                    rail.accessible_label().as_deref() == Some("Settings, Pod update available"),
                    "Settings rail button has an accessible update label and a count of one",
                );
                let gets = requests("GET", PATH);
                check(
                    gets.len() == 1 && gets[0]["query"] == json!({}),
                    "initial connection checks once using the Host cache",
                );
                app.engine
                    .borrow_mut()
                    .set_reading_theme("obsidian-frost-dark");
                crate::pump();
                run_command(window, "split-right");
                true
            }),
        ),
        (
            "one sidebar toggle with two panes",
            Box::new(|_, window, elapsed| {
                if window.get_panes().iter().filter(|pane| pane.shown).count() != 2
                    || elapsed < Duration::from_millis(350)
                {
                    return false;
                }
                let toggles = ElementQuery::from_root(window)
                    .match_predicate(|item| item.accessible_id().as_deref() == Some(SIDEBAR_TOGGLE))
                    .find_all();
                check(
                    toggles.len() == 1,
                    "two panes share one Activity bar sidebar toggle",
                );
                let Some(toggle) = toggles.first() else {
                    return false;
                };
                let (_, y, _, h) = rect(toggle);
                let header = window.global::<crate::Look>().get_header_height();
                let Some(chats) = labelled("Chats") else {
                    return false;
                };
                check(
                    (y + h / 2. - header / 2.).abs() <= 1. && chats.1 >= header,
                    "the sidebar toggle is centered in the header above primary navigation",
                );
                check(
                    selection_mark(window, chats),
                    "the selection mark is centered on Chats",
                );
                click(window, toggle);
                check(
                    !window.get_sidebar_visible(),
                    "the Activity bar toggle closes the window sidebar",
                );
                click(window, toggle);
                check(
                    window.get_sidebar_visible(),
                    "the same toggle reopens the window sidebar",
                );
                check(
                    window.get_panes().iter().filter(|pane| pane.shown).count() == 2,
                    "both panes stay open when toggling the sidebar",
                );
                run_command(window, "close-pane");

                let Some((x, y, w, h)) = labelled("Updates") else {
                    return false;
                };
                click_at(window, x + w / 2., y + h / 2.);
                true
            }),
        ),
        (
            "selection mark glides to Updates",
            Box::new(|_, window, elapsed| {
                let Some(updates) = labelled("Updates") else {
                    return false;
                };
                let Some(rail) = element(window, "rail-settings") else {
                    return false;
                };
                if window.get_surface() != "updates" || elapsed < Duration::from_millis(350) {
                    return false;
                }
                check(
                    selection_mark(window, updates),
                    "the selection mark glides to Updates",
                );
                click(window, &rail);
                true
            }),
        ),
        (
            "scope menu badge",
            Box::new(|_, window, _| {
                let Some(menu) = element(window, "settings-scope") else {
                    return false;
                };
                if window.get_surface() != "settings" {
                    return false;
                }
                check(
                    menu.accessible_description()
                        .is_some_and(|text| text.ends_with("Pod update available")),
                    "the scope menu announces the available update",
                );
                true
            }),
        ),
        pick_host_menu,
        pick_host,
        (
            "Obsidian Frost card",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(300) || element(window, UPDATE).is_none() {
                    return false;
                }
                check(
                    window.get_settings_scope() == "host"
                        && element(window, "host-software-update").is_some(),
                    "Software Update is visible on the default Connected Host page",
                );
                check(
                    window.get_connection() == "live"
                        && element(window, "settings-scope")
                            .and_then(|e| e.accessible_description())
                            .is_some_and(|text| text.starts_with("Connected")),
                    "the scope menu shows a live connection",
                );
                let size = window.window().size();
                check(
                    size.width == 1280 && size.height == 800,
                    "the capture is 1280×800",
                );
                super::layout_proofs::update_plain(window, "host-update-check");
                shot(&out, "host-update-obsidian-frost");
                app.engine.borrow_mut().set_reading_theme("studio-light");
                crate::pump();
                true
            }),
        ),
        (
            "Studio Light card and Settings search",
            Box::new(move |_, window, elapsed| {
                let Some(update) = element(window, UPDATE) else {
                    return false;
                };
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    update.accessible_label().as_deref() == Some("Update Pod"),
                    "update button is visible",
                );
                let Some(toggle) = element(window, AUTO_UPDATE) else {
                    return false;
                };
                click(window, &toggle);
                true
            }),
        ),
        (
            "save automatic updates and find the card through search",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(350)
                    || app.engine.borrow().host_update().auto_update != Some(true)
                {
                    return false;
                }
                let patches = requests("PATCH", PATH);
                check(
                    patches.len() == 1
                        && patches[0]["body"] == json!({"auto_update": true})
                        && patches[0]["authorization"] == "Bearer probe-token",
                    "Auto-update Host sends one authenticated PATCH",
                );
                super::layout_proofs::update_plain(window, AUTO_UPDATE);
                shot(&light, "settings-software-update");
                headless::press("/");
                headless::type_text("software update");
                true
            }),
        ),
        (
            "force check from search",
            Box::new(|_, window, _| {
                if window.get_settings_query() != "software update" {
                    return false;
                }
                check(
                    window
                        .get_setting_rows()
                        .iter()
                        .find(|r| r.kind != "section")
                        .is_some_and(|r| r.id == "host-software-update"),
                    "Settings search finds the Software Update card first",
                );
                let Some(button) = element(window, "host-update-check") else {
                    return false;
                };
                click(window, &button);
                true
            }),
        ),
        (
            "start from search",
            Box::new(|app, window, _| {
                let requests = requests("GET", PATH);
                if !requests.iter().any(|r| r["query"] == json!({"force":"1"}))
                    || app.engine.borrow().host_update().checking
                {
                    return false;
                }
                check(
                    requests.len() == 2,
                    "the Check button sends one force=1 read",
                );
                let Some(button) = element(window, UPDATE) else {
                    return false;
                };
                click(window, &button);
                true
            }),
        ),
        (
            "authenticated POST and progress",
            Box::new(|app, window, _| {
                if !app
                    .engine
                    .borrow()
                    .host_update()
                    .status_message
                    .starts_with("Updating Pod.")
                {
                    return false;
                }
                let posted = posts(PATH);
                check(
                    posted.len() == 1
                        && posted[0]["body"] == json!({})
                        && posted[0]["authorization"] == "Bearer probe-token",
                    "the update button sends one authenticated POST with an empty object",
                );
                let Some(button) = element(window, UPDATE) else {
                    return false;
                };
                check(
                    button.accessible_label().as_deref() == Some("Updating…"),
                    "the button shows update progress",
                );
                check(
                    !window.get_host_update_available(),
                    "running status hides the update badge",
                );
                click(window, &button);
                true
            }),
        ),
        (
            "running attempt returned by GET keeps the update button disabled",
            Box::new(|app, window, _| {
                if app.engine.borrow().host_update().status_message != "Updating Pod…" {
                    return false;
                }
                let Some(button) = element(window, UPDATE) else {
                    return false;
                };
                check(
                    button.accessible_label().as_deref() == Some("Updating…")
                        && !window.get_host_update_available(),
                    "the running attempt reported by the Host shows progress without a badge",
                );
                click(window, &button);
                check(
                    posts(PATH).len() == 1,
                    "the running attempt disables the button",
                );
                check(
                    control(
                        "/__control/host-update",
                        &json!({"version": RELEASE, "updating": false}),
                    )
                    .is_ok(),
                    "fixture publishes the new running Host version",
                );
                check(
                    control("/__control/outage", &json!({"seconds": 0.2})).is_ok(),
                    "fixture drops the event stream as on a Host restart",
                );
                true
            }),
        ),
        (
            "reconnect clears both badges",
            Box::new(|app, window, _| {
                if app.engine.borrow().host_update().current_version != RELEASE {
                    return false;
                }
                check(
                    !app.engine.borrow().host_update().updating
                        && !window.get_host_update_available(),
                    "reconnected Host clears running update and availability",
                );
                check(
                    element(window, "rail-settings")
                        .and_then(|e| e.accessible_value())
                        .unwrap_or_default()
                        .is_empty()
                        && element(window, "settings-scope")
                            .and_then(|e| e.accessible_description())
                            .as_deref()
                            == Some("Connected"),
                    "the rail and scope menu both clear their badges",
                );
                check(
                    requests("GET", PATH)
                        .last()
                        .is_some_and(|r| r["query"] == json!({})),
                    "the reconnect reads status using the Host cache",
                );
                check(
                    posts(PATH).len() == 1,
                    "pressing Updating cannot send another POST",
                );
                check(
                    control(
                        "/__control/host-update",
                        &json!({
                            "latest_version": "8ff259fb2ac0", "can_update_in_app": false,
                        }),
                    )
                    .is_ok(),
                    "fixture offers an installer-only release",
                );
                let Some(button) = element(window, "host-update-check") else {
                    return false;
                };
                click(window, &button);
                true
            }),
        ),
        (
            "manual installer command",
            Box::new(|app, window, _| {
                if !app.engine.borrow().host_update().update_available {
                    return false;
                }
                let Some(button) = element(window, "host-update-copy") else {
                    return false;
                };
                check(
                    element(window, UPDATE).is_none(),
                    "installer-only Host offers Copy command in place of Update",
                );
                click(window, &button);
                check(
                    crate::platform::clipboard::text().as_deref()
                        == Some("pod-host-installer --update"),
                    "Copy command copies the Host's installer instructions exactly",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
