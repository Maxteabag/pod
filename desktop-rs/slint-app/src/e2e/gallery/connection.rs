//! Measure the connection status of the shortcut bar, including the dot and
//! its backdrop, and read the words of the connection dialog.
//! The Host stays live. Other states and the presence of an access key are
//! exercised on the presentation bridge only, with no credential changes.
mod body;
pub(super) mod scope;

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

fn shortcut_hints(w: &AppWindow, tree: &ItemRc, footer: &Rect, status: &Rect) {
    let Some(bar) = chrome_layout_checks::descendant(tree, "shortcut-footer") else {
        return check(false, "missing shortcut footer");
    };
    let mut strip = None;
    row_overlap_checks::visit(&bar, &mut |item| {
        if item.downcast::<i_slint_core::items::Flickable>().is_some() && item.is_visible() {
            strip = Some(item.clone());
        }
        strip.is_some()
    });
    let (Some(strip), Some(first)) = (strip, w.get_hints().row_data(0)) else {
        return check(false, "missing shortcut hints");
    };
    let lane = row_overlap_checks::rect(&strip);
    let key = errorbar::label_bounds(&strip, &first.keys);
    let label = clarp_core::i18n::translate("shortcut label", "{}:", "", None, &[&first.label]);
    let name = errorbar::label_bounds(&strip, &label);
    let inline = lane.0 + lane.2 + 15.5 <= status.0;
    check(
        within(&lane, footer)
            && name.zip(key).is_some_and(|(n, k)| {
                n.0 + n.2 + 5.5 <= k.0 && within(&n, &lane) && within(&k, &lane)
            })
            && (inline || (lane.1 + lane.3 <= status.1 + 0.5 && footer.2 < 720.)),
        &format!(
            "shortcut hints {lane:?} show {label:?} {name:?} and {:?} {key:?} clear of status {status:?} inside {footer:?}",
            first.keys
        ),
    );
}

/// The dialog names the state in words only while something is off, and the
/// main button says what it does or is doing. Connected, there is no main button.
fn inspect_dialog(w: &AppWindow, state: &str, words: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let translated = |words: &str| clarp_core::i18n::translate("", words, "", None, &[]);
    let shown = |id: &str| {
        chrome_layout_checks::descendant(&tree, id).is_some_and(|node| node.is_visible())
    };
    let Some(parent) = area("connection-card") else {
        return check(false, "the connection card is absent");
    };
    let size = w.window().size().to_logical(w.window().scale_factor());
    let window = (0., 0., size.width, size.height);
    let busy = matches!(state, "connecting" | "pairing");
    let said = shown("connection-status");
    check(
        said == (state != "live" && !busy),
        &format!("{state} shows a status line: {said}"),
    );
    let mut occupied = Vec::new();
    if said && let Some(item) = element("connection-status") {
        let r = rect(&item);
        let label = translated(words);
        let text = chrome_layout_checks::descendant(&tree, "connection-status")
            .and_then(|node| errorbar::label_bounds(&node, &label));
        check(
            item.accessible_label().as_deref() == Some(label.as_str())
                && text.is_some()
                && within(&r, &parent),
            &format!("{state} reads {label:?} at {text:?} in {r:?}"),
        );
        occupied.push(r);
    }
    for action in ["connection-cancel", "connection-forget", "connection-submit"] {
        if action != "connection-forget" && state == "live" {
            check(!shown(action), &format!("no {action} on the connected computer"));
            continue;
        }
        let Some(button) = element(action) else {
            check(false, &format!("missing {action}"));
            continue;
        };
        let expected = action == "connection-cancel" || !busy;
        check(
            button.accessible_enabled() == Some(expected),
            &format!("{state} {action} enabled={expected}"),
        );
        let caption = button.accessible_label().unwrap_or_default();
        if action == "connection-submit" {
            let main = translated(match state {
                _ if busy => words,
                _ => "Connect",
            });
            check(
                caption == main.as_str(),
                &format!("{state} main button reads {caption:?}, expected {main:?}"),
            );
        }
        let b = rect(&button);
        let ink = chrome_layout_checks::descendant(&tree, action)
            .and_then(|node| errorbar::label_bounds(&node, &caption));
        check(
            !caption.is_empty()
                && ink.is_some_and(|i| i.0 - b.0 >= 11.5 && b.0 + b.2 - i.0 - i.2 >= 11.5),
            &format!("{action} {caption:?} fits {b:?} with text in {ink:?}"),
        );
        let fits = within(&b, &parent)
            && within(&b, &window)
            && occupied
                .iter()
                .all(|a: &Rect| a.0 + a.2 + 5.5 <= b.0 || a.1 + a.3 + 5.5 <= b.1);
        check(fits, &format!("{action} {b:?} clears the status and other actions"));
        occupied.push(b);
    }
}

fn inspect(w: &AppWindow, state: &str, words: &str) {
    let id = "shortcut-status";
    let frame = "shortcut-footer";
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
    shortcut_hints(w, &tree, &parent, &r);
    let palette = w.global::<Palette>();
    let paper = rgb(palette.get_sunken());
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
                    if dialog {
                        inspect_dialog(w, state, words);
                    } else {
                        inspect(w, state, words);
                    }
                    if dialog || matches!(state, "live" | "unauthorized") {
                        let prefix = if dialog { "connection" } else { "shortcut" };
                        shot(&out, &format!("{prefix}-{state}"));
                    }
                    true
                }),
            ));
        }
    }
    body::stages(stages, out);
    stages.push((
        "close Connection",
        Box::new(|_, w, _| {
            w.global::<ConnectionBridge>()
                .set_dialog_state("live".into());
            native_ui_checks::click("connection-close")
        }),
    ));
}
