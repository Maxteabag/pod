//! Measure the actual connection status, including the dot and its backdrop.
//! The Host stays live. Other states and the presence of a device key are
//! exercised on the presentation bridge only, with no credential changes.
use super::*;
use crate::{AppWindow, ConnectionBridge, Palette};
use beauty_compiler::geometry::status_ink;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};
use native_ui_checks::element;

fn area(id: &str) -> Option<Rect> {
    element(id).as_ref().map(rect)
}

fn rgb(color: slint::Color) -> [u8; 3] {
    [color.red(), color.green(), color.blue()]
}

fn inspect(w: &AppWindow, dialog: bool, state: &str, words: &str) {
    let id = if dialog {
        "connection-status"
    } else {
        "shortcut-status"
    };
    let frame = if dialog {
        "connection-card"
    } else {
        "shortcut-footer"
    };
    let Some(item) = element(id) else {
        return check(false, &format!("{state} missing {id}"));
    };
    let r @ (x, y, width, height) = rect(&item);
    let (left, top, right, bottom) = (x, y, x + width, y + height);
    let name = item.accessible_label().unwrap_or_default();
    let label = clarp_core::i18n::translate("", words, "", None, &[]);
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let text = chrome_layout_checks::descendant(&tree, id)
        .and_then(|node| errorbar::label_bounds(&node, &label));
    check(
        name == label && text.is_some_and(|t| t.0 >= left + 11.5 && within(&t, &r)),
        &format!(
            "{state} {id} name {name:?}, expected {label:?}, readable label {text:?} in {r:?}"
        ),
    );
    let Some(parent) = area(frame) else {
        return check(false, "status parent absent");
    };
    let size = w.window().size().to_logical(w.window().scale_factor());
    check(
        within(&r, &parent) && within(&r, &(0., 0., size.width, size.height)),
        &format!("{id} {r:?} inside {frame} {parent:?}"),
    );
    if dialog {
        let mut occupied = vec![r];
        for action in [
            "connection-cancel",
            "connection-forget",
            "connection-submit",
        ] {
            let Some(button) = element(action) else {
                check(false, &format!("missing {action}"));
                continue;
            };
            let expected =
                action == "connection-cancel" || !matches!(state, "connecting" | "pairing");
            check(
                button.accessible_enabled() == Some(expected),
                &format!("{state} {action} enabled={expected}"),
            );
            let caption = button.accessible_label().unwrap_or_default();
            let b = rect(&button);
            let ink = chrome_layout_checks::descendant(&tree, action)
                .and_then(|node| errorbar::label_bounds(&node, &caption));
            check(
                !caption.is_empty()
                    && ink.is_some_and(|i| i.0 - b.0 >= 11.5 && b.0 + b.2 - i.0 - i.2 >= 11.5),
                &format!("{action} {caption:?} fits {b:?} with text in {ink:?}"),
            );
            let fits = within(&b, &parent)
                && within(&b, &(0., 0., size.width, size.height))
                && occupied
                    .iter()
                    .all(|a| a.0 + a.2 + 5.5 <= b.0 || a.1 + a.3 + 5.5 <= b.1);
            check(
                fits,
                &format!("{action} {b:?} clears status and other actions"),
            );
            occupied.push(b);
        }
    }
    let palette = w.global::<Palette>();
    let paper = rgb(if dialog {
        palette.get_raised()
    } else {
        palette.get_sunken()
    });
    let dot = rgb(if state == "live" {
        palette.get_success()
    } else {
        palette.get_warning()
    });
    let muted = rgb(palette.get_muted());
    let img = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let px = |at: f32| (at * scale).round() as u32;
    let mut ink = Vec::new();
    let mut unwanted = 0;
    let mut letters = 0;
    for row in px(top + 1.)..px(bottom - 1.) {
        for col in px(left)..px(right) {
            let Some(p) = img.get_pixel_checked(col, row) else {
                continue;
            };
            if col < px(left + 10.) {
                if status_ink(p.0, paper, dot) {
                    ink.push((col, row));
                } else if p.0 != paper
                    && (col >= px(left + 7.)
                        || ((row as f32 + 0.5) / scale - y - height / 2.).abs() > 4.)
                {
                    unwanted += 1;
                }
            } else if status_ink(p.0, paper, muted) {
                letters += 1;
            }
        }
    }
    let span = |coord: fn(&(u32, u32)) -> u32| {
        let values = ink.iter().map(coord);
        let a = values.clone().min().unwrap_or_default() as f32;
        let b = values.max().unwrap_or_default() as f32 + 1.;
        ((a + b) / 2., b - a)
    };
    let (cx, dx) = span(|p| p.0);
    let (cy, dy) = span(|p| p.1);
    let coverage = ink.len() as f32 / (dx * dy);
    check(
        (dx - 6. * scale).abs() <= 1.
            && (dy - 6. * scale).abs() <= 1.
            && (cx - (x + 3.) * scale).abs() <= 1.
            && (cy - (y + height / 2.) * scale).abs() <= 1.
            && (0.60..0.96).contains(&coverage)
            && unwanted == 0
            && letters >= 5,
        &format!(
            "{id} {state} dot {dx}x{dy} at {cx},{cy} scale {scale} coverage {coverage:.2}, tinted pixels {unwanted}, muted text pixels {letters}"
        ),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "enable shortcuts",
        Box::new(|_, w, _| {
            crate::look::set_pref(&app_now(), w, "shortcutbar", "on");
            true
        }),
    ));
    for dialog in [false, true] {
        if dialog {
            stages.push((
                "open Connection",
                Box::new(|_, w, _| {
                    w.set_connection("live".into());
                    w.invoke_run_command("connection".into());
                    true
                }),
            ));
        }
        for (state, words) in [
            ("live", "Connected"),
            ("reconnecting", "Reconnecting…"),
            ("offline", "Offline"),
            ("unauthorized", "Sign in again"),
            ("connecting", "Connecting…"),
            ("pairing", "Pairing…"),
        ] {
            let out = out.to_owned();
            let mut ready = None;
            stages.push((
                "read connection status",
                Box::new(move |app, w, t| {
                    let bridge = w.global::<ConnectionBridge>();
                    if dialog {
                        if w.get_overlay() != "connection" {
                            return false;
                        }
                        if bridge.get_dialog_state() != state || !bridge.get_stored_credential() {
                            bridge.set_stored_credential(true);
                            bridge.set_dialog_state(state.into());
                            ready = None;
                        }
                    } else if w.get_connection() != state {
                        w.set_connection(state.into());
                        ready = None;
                    }
                    let (since, frame) = *ready.get_or_insert((t, headless::frames_drawn()));
                    if t - since < Duration::from_millis(320) || headless::frames_drawn() <= frame {
                        return false;
                    }
                    if !dialog && state == "live" {
                        let setting = crate::catalogue::setting("connection")
                            .expect("Host connection setting");
                        let value = setting.value(app);
                        let label = clarp_core::i18n::translate("", words, "", None, &[]);
                        check(
                            value.starts_with(&label),
                            &format!("Host setting begins with {label:?}"),
                        );
                    }
                    inspect(w, dialog, state, words);
                    if dialog || state == "live" {
                        let prefix = if dialog { "connection" } else { "shortcut" };
                        shot(&out, &format!("{prefix}-{state}"));
                    }
                    true
                }),
            ));
        }
    }
    // An unavailable second Host must never borrow the live Host's
    // green dot or expose the primary device's Forget action.
    stages.push((
        "open peer repair",
        Box::new(|_, w, _| {
            w.invoke_open_host_action("http://127.0.0.1:9".into(), "pair".into());
            true
        }),
    ));
    for (state, words) in [("unauthorized", "Sign in again"), ("pairing", "Pairing…")] {
        let mut ready = None;
        stages.push((
            "separate peer and primary",
            Box::new(move |_, w, t| {
                let bridge = w.global::<ConnectionBridge>();
                if bridge.get_dialog_state() != state || !bridge.get_stored_credential() {
                    bridge.set_stored_credential(true);
                    bridge.set_dialog_state(state.into());
                    ready = None;
                }
                if t - *ready.get_or_insert(t) < Duration::from_millis(350) {
                    return false;
                }
                let translated = |s| clarp_core::i18n::translate("", s, "", None, &[]);
                let name = |id| element(id).and_then(|b| b.accessible_label());
                check(
                    !w.get_repair_target().is_empty()
                        && name("shortcut-status").as_deref()
                            == Some(translated("Connected").as_str())
                        && name("connection-status").as_deref() == Some(translated(words).as_str()),
                    &format!("primary stays connected during peer {state}"),
                );
                let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
                check(
                    chrome_layout_checks::descendant(&tree, "connection-forget")
                        .is_none_or(|b| !b.is_visible())
                        && element("connection-submit").and_then(|b| b.accessible_enabled())
                            == Some(state != "pairing"),
                    "peer cannot forget primary credentials or submit twice",
                );
                true
            }),
        ));
    }
    stages.push((
        "cancel peer repair",
        Box::new(|_, _, _| native_ui_checks::click("connection-cancel")),
    ));
    stages.push((
        "cancel returned to the same Host",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            check(
                w.get_overlay().is_empty() && app.engine.borrow().connection_state() == "live",
                "cancel preserves the primary connection",
            );
            true
        }),
    ));
}
