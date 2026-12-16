//! A docked viewer participates in split navigation and restores focus when closed.
use std::time::Duration;

use slint::platform::Key;

use super::{element, press};
use crate::{
    AppWindow,
    e2e::{Stage, app_now, check, shot, split_focus::keyboard_region},
    headless,
};

fn docked(window: &AppWindow) -> bool {
    window.get_overlay() == crate::block_view::OVERLAY
        && crate::artifact_panel::is_open(window)
        && !crate::artifact_panel::is_fullscreen(window)
        && element("block-view-code").is_some()
}

pub(super) fn stages(out: String) -> Vec<Stage> {
    let folded = out.clone();
    vec![
        (
            "transcript focus in chat",
            Box::new(|_, window, _| {
                let app = app_now();
                crate::look::set_pref(&app, window, "shortcutbar", "off");
                app.focus_transcript();
                true
            }),
        ),
        (
            "expand code alongside the unfocused editor",
            Box::new(|app, window, elapsed| {
                if elapsed < Duration::from_millis(250) || app.active_report().composer_focused {
                    return false;
                }
                check(
                    !window.get_shortcuts_visible()
                        && app.active_draft().is_empty(),
                    "Transcript focus with an empty draft and hints off",
                );
                check(press("code-expand"), "expand the code in a second pane");
                true
            }),
        ),
        (
            "return to chat without closing the dock",
            Box::new(|app, window, elapsed| {
                if !docked(window)
                    || !app.engine.borrow().panes().active_is_artifact()
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                check(
                    window.get_artifact_panel_focused(),
                    "the expanded code receives focus",
                );
                headless::press_with(&[Key::Control, Key::Alt], Key::LeftArrow);
                true
            }),
        ),
        (
            "focus the folded chat beside the dock",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                let focused = keyboard_region(window);
                let id = app.active_id();
                check(
                    docked(window)
                        && !app.engine.borrow().panes().active_is_artifact()
                        && focused == Some(format!("chat:{id}")),
                    &format!(
                        "Ctrl+Alt+Left gives the keyboard to chat {id} with the dock open, got {focused:?}"
                    ),
                );
                check(
                    element(&format!("composer-box:{id}")).is_none(),
                    "the empty composer occupies no space",
                );
                shot(&folded, "codeblocks-04-folded");
                headless::press("i");
                true
            }),
        ),
        (
            "type beside the dock",
            Box::new(|app, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                let id = app.active_id();
                let focus = keyboard_region(window);
                check(
                    docked(window)
                        && app.active_report().composer_focused
                        && focus == Some(format!("composer-box:{id}"))
                        && element(&format!("composer-box:{id}"))
                            .is_some_and(|e| e.size().height >= 24.),
                    &format!("i opens the editor in {id} beside code, got {focus:?}"),
                );
                headless::type_text("Review 42");
                true
            }),
        ),
        (
            "record the draft with the dock open",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    docked(window) && app.active_draft() == "Review 42",
                    &format!(
                        "the chat receives exactly the typed text, got {:?}",
                        app.active_draft()
                    ),
                );
                shot(&out, "codeblocks-05-insert");
                true
            }),
        ),
    ]
}
