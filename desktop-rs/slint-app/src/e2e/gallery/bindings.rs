//! Exercise the keyboard route to the shortcut editor without changing any bindings.
use super::*;
use crate::{AppWindow, KeymapBridge};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::platform::Key;

fn field(w: &AppWindow) -> Option<String> {
    // i18n: Key bindings editor, search field accessibility label
    let label = clarp_core::tr!("Filter key bindings");
    ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_role() == Some(AccessibleRole::TextInput)
                && e.accessible_label().as_deref() == Some(label.as_str())
                && e.size().width > 0.
                && e.size().height > 0.
        })
        .find_first()
        .map(|e| e.accessible_value().unwrap_or_default().to_string())
}

fn scene(
    out: &str,
    name: &'static str,
    ready: fn(&AppWindow) -> bool,
    next: fn(),
) -> Stage {
    let out = out.to_owned();
    let mut start = None;
    (name, Box::new(move |_, w, elapsed| {
        if elapsed < Duration::from_millis(300) || w.get_overlay() != "keymap" || !ready(w) {
            start = None;
            return false;
        }
        let frame = headless::frames_drawn();
        if *start.get_or_insert(frame) == frame {
            headless::full_frame();
            return false;
        }
        let b = w.global::<KeymapBridge>();
        let query = field(w);
        let bounds = |id| native_ui_checks::element(id).map(|element| rect(&element));
        let card = bounds("keymap-card");
        let heading = bounds("keymap-heading");
        let reset = bounds("keymap-reset");
        let fits = card.is_some_and(|area| {
            in_window(w, card)
                && heading.is_some_and(|r| within(&r, &area))
                && reset.is_some_and(|r| within(&r, &area))
        });
        println!("bindings bounds {name} fits={fits} card={card:?} heading={heading:?} reset={reset:?}");
        println!(
            "bindings {name} field {query:?} rows {} count {:?} status {:?} error {:?}",
            b.get_rows().row_count(), b.get_count(), b.get_status(), b.get_error()
        );
        shot(&out, name);
        next();
        true
    }))
}

fn next_agent(w: &AppWindow) -> bool {
    let rows = w.global::<KeymapBridge>().get_rows();
    rows.iter().any(|row| row.current && row.action == "next-agent")
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open shortcut editor", Box::new(|_, _, _| {
        headless::press_with(&[Key::Control, Key::Alt], ",");
        true
    })));
    stages.push(scene(out, "bindings-01-list", |w| {
        w.global::<KeymapBridge>().get_rows().row_count() > 1
    }, || {
        headless::press("/");
        headless::type_text("zzz-no-such-action");
    }));
    stages.push(scene(out, "bindings-02-empty", |w| {
        w.global::<KeymapBridge>().get_rows().row_count() == 0
    }, || headless::press(Key::Escape)));
    stages.push(scene(out, "bindings-03-cleared", |w| {
        w.global::<KeymapBridge>().get_rows().row_count() > 1
    }, || {
        headless::press("/");
        headless::type_text("next agent");
    }));
    stages.push(scene(out, "bindings-04-query", next_agent, || headless::press(Key::Return)));
    stages.push(scene(out, "bindings-05-selected", next_agent, || headless::press(Key::Return)));
    stages.push(scene(out, "bindings-06-capture", |w| {
        next_agent(w) && !w.global::<KeymapBridge>().get_status().is_empty()
    }, || headless::press_with(&[Key::Control], "j")));
    stages.push(scene(out, "bindings-07-conflict", |w| {
        w.global::<KeymapBridge>().get_error().contains("Ctrl+J")
    }, || headless::press(Key::Escape)));
    stages.push(scene(out, "bindings-08-kept", |w| {
        next_agent(w) && w.global::<KeymapBridge>().get_error().is_empty()
    }, || headless::press(Key::Tab)));
    stages.push(scene(out, "bindings-09-profile", |w| {
        w.get_keymap_json_focused() && w.global::<KeymapBridge>().get_profile().contains("\"version\": 2")
    }, || headless::press(Key::Escape)));
    stages.push(("close the editor", Box::new(|_, w, _| {
        if w.get_keymap_json_focused() {
            return false;
        }
        check(
            w.global::<KeymapBridge>().get_rows().iter().any(|r| {
                r.current && r.action == "next-agent" && !r.custom && !r.keys.contains("Ctrl+J")
            }),
            "declined conflict leaves the default binding unchanged",
        );
        headless::press(Key::Escape);
        true
    })));
    stages.push(("back to chat", Box::new(|_, w, _| w.get_overlay().is_empty())));
}
