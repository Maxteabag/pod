//! Exercise the keyboard route to the shortcut editor without changing any bindings.
use super::*;
use crate::{AppWindow, KeymapBridge};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::platform::Key;

fn field(w: &AppWindow) -> Option<i_slint_backend_testing::ElementHandle> {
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
        let query = field(w).map(|e| e.accessible_value().unwrap_or_default().to_string());
        check(
            b.get_filtering() == matches!(name, "bindings-02-empty" | "bindings-04-query"),
            &format!("{name} has the expected keyboard filter state"),
        );
        let expected = match name {
            "bindings-01-list" | "bindings-03-cleared" => "",
            "bindings-02-empty" => "zzz-no-such-action",
            _ => "next agent",
        };
        check(query.as_deref() == Some(expected), &format!("{name} shows the current filter"));
        let bounds = |id| native_ui_checks::element(id).map(|element| rect(&element));
        let card = bounds("keymap-card");
        let heading = bounds("keymap-heading");
        let reset = bounds("keymap-reset");
        let done = bounds("keymap-done");
        let scene_item = match name {
            "bindings-02-empty" => bounds("keymap-no-results"),
            "bindings-06-capture" => bounds("keymap-status"),
            "bindings-07-conflict" => bounds("keymap-error"),
            "bindings-09-profile" => {
                // i18n: Key bindings editor, accessible name of the JSON field
                let label = clarp_core::tr!("Keymap JSON");
                // In Chinese the disclosure button and text area share a label.
                ElementQuery::from_root(w)
                    .match_predicate(move |e| {
                        e.accessible_role() != Some(AccessibleRole::Button)
                            && e.accessible_label().as_deref() == Some(label.as_str())
                            && e.size().height > 0.
                            && e.size().width > 0.
                    })
                    .find_first()
                    .map(|e| rect(&e))
            }
            _ => field(w).map(|e| rect(&e)),
        };
        let fits = card.is_some_and(|area| {
            in_window(w, card)
                && heading.is_some_and(|r| within(&r, &area))
                && reset.is_some_and(|r| within(&r, &area))
                && done.is_some_and(|r| within(&r, &area))
                && scene_item.is_some_and(|r| within(&r, &area))
        });
        check(fits, &format!("{name} controls fit the card {scene_item:?} {done:?}"));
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
    stages.push(("return to the search field", Box::new(|_, w, _| {
        if w.get_keymap_json_focused() {
            return false;
        }
        check(
            w.global::<KeymapBridge>().get_rows().iter().any(|r| {
                r.current && r.action == "next-agent" && !r.custom && !r.keys.contains("Ctrl+J")
            }),
            "declined conflict leaves the default binding unchanged",
        );
        let Some(field) = field(w) else { return false };
        let (x, y, width, height) = rect(&field);
        headless::click(x + width / 2., y + height / 2.);
        true
    })));
    stages.push(("edit the filter directly", Box::new(|_, w, _| {
        if !w.get_keymap_json_focused() {
            return false;
        }
        headless::press_with(&[Key::Control], "a");
        headless::type_text("previous agent");
        headless::press(Key::Return);
        true
    })));
    stages.push(("verify direct filter edit", Box::new(|_, w, _| {
        if w.get_keymap_json_focused() {
            return false;
        }
        check(
            field(w).and_then(|e| e.accessible_value()).as_deref() == Some("previous agent")
                && w.global::<KeymapBridge>().get_rows().iter().any(|r| r.current && r.action == "previous-agent"),
            "a pointer edit replaces the slash filter and preserves the space",
        );
        headless::press("/");
        headless::type_text("next agent");
        true
    })));
    stages.push(("click the filtered action", Box::new(|_, w, elapsed| {
        if elapsed < Duration::from_millis(250) || !next_agent(w) || !w.global::<KeymapBridge>().get_filtering() {
            return false;
        }
        native_ui_checks::click("keymap-action:next-agent")
    })));
    stages.push(("cancel pointer capture", Box::new(|_, w, _| {
        let b = w.global::<KeymapBridge>();
        if b.get_status().is_empty() {
            return false;
        }
        check(next_agent(w) && !b.get_filtering(), "clicking a filtered action leaves slash search");
        headless::press(Key::Escape);
        true
    })));
    stages.push(("close the editor", Box::new(|_, w, _| {
        let b = w.global::<KeymapBridge>();
        if !b.get_status().is_empty() {
            return false;
        }
        check(next_agent(w) && !b.get_filtering(), "cancelling pointer capture returns to the filtered list");
        headless::press(Key::Escape);
        true
    })));
    stages.push(("back to chat", Box::new(|_, w, _| w.get_overlay().is_empty())));
}
