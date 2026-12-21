//! Identify similar shortcut actions without saving any key changes.
use super::*;
use crate::KeymapBridge;
use slint::platform::Key;

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open shortcuts", Box::new(|_, _, _| {
        headless::press_with(&[Key::Control, Key::Alt], ",");
        true
    })));
    stages.push(("record action names", Box::new(|_, w, _| {
        let rows = w.global::<KeymapBridge>().get_rows();
        if w.get_overlay() != "keymap" || rows.row_count() == 0 {
            return false;
        }
        let mut names = std::collections::BTreeMap::<String, Vec<String>>::new();
        for row in rows.iter() {
            names.entry(row.label.to_string()).or_default().push(row.action.to_string());
        }
        println!("shortcut labels {} actions {}", names.len(), rows.row_count());
        check(names.len() == rows.row_count(), "each shortcut action has a distinct name");
        for (label, ids) in names.iter().filter(|(_, ids)| ids.len() > 1) {
            println!("shared shortcut {label} = {}", ids.join(", "));
        }
        true
    })));
    for (name, query, target, scope, capture) in [
        ("names-01-stop", "stop", "stop-agent", "main", false),
        ("names-02-open", "open", "agent-open", "main", false),
        ("names-03-next", "next", "agent-next", "main", false),
        ("names-04-previous", "previous", "agent-previous", "main", false),
        ("names-05-choices", "profile-", "profile-right", "main", false),
        ("names-06-backend", "transit-", "transit-enter", "transit", false),
        ("names-07-profile", "profile-", "profile-left", "profile", false),
        ("names-08-left", "profile-", "profile-left", "profile", true),
        ("names-09-right", "profile-", "profile-right", "profile", true),
        ("names-10-player", "artifact-expand", "artifact-expand", "main", false),
        ("names-11-panes", "move-pane", "move-pane-down", "main", false),
        ("names-12-zoom", "chat-zoom", "chat-zoom-in", "main", false),
        ("names-13-interface", "ui-", "ui-larger", "main", false),
    ] {
        stages.push(("filter shortcut names", Box::new(move |_, w, _| {
            let editor = w.global::<KeymapBridge>();
            if !editor.get_status().is_empty() {
                return false;
            }
            if editor.get_context() != crate::keymap::context_name(scope).as_str() {
                headless::press(if scope == "main" { Key::RightArrow } else { Key::LeftArrow });
                return false;
            }
            headless::press("/");
            headless::type_text(query);
            headless::press(Key::Return);
            true
        })));
        stages.push(("select shortcut by action", Box::new(move |_, w, _| {
            let b = w.global::<KeymapBridge>();
            if b.get_filtering() || b.get_filter() != query {
                return false;
            }
            let Some(index) = b.get_rows().iter().position(|r| r.action == target) else {
                return false;
            };
            headless::press(Key::Home);
            for _ in 0..index {
                headless::press(Key::DownArrow);
            }
            if capture {
                headless::press(Key::Return);
            }
            true
        })));
        let out = out.to_owned();
        let mut first = None;
        stages.push((name, Box::new(move |_, w, elapsed| {
            let b = w.global::<KeymapBridge>();
            let current = b.get_rows().iter().find(|r| r.current && r.action == target);
            let Some(row) = current else { return false };
            let capturing = !b.get_status().is_empty();
            if elapsed < Duration::from_millis(300) || capture != capturing {
                return false;
            }
            let frame = headless::frames_drawn();
            if *first.get_or_insert(frame) == frame {
                headless::full_frame();
                return false;
            }
            let bounds = native_ui_checks::element(&format!("keymap-action:{target}")).map(|e| rect(&e));
            check(in_window(w, bounds), &format!("{name} reaches {target} at {bounds:?}"));
            if capture {
                check(b.get_status().contains(row.label.as_str()), &format!("{name} prompt names the selected action"));
            }
            check(b.get_error().is_empty() && !row.custom, &format!("{name} preserves the defaults"));
            println!("shortcut {name} {target} label={} keys={} context={} status={}",
                row.label, row.keys, b.get_context(), b.get_status());
            shot(&out, name);
            if capture {
                headless::press(Key::Escape);
            }
            true
        })));
    }
    stages.push(("close shortcuts", Box::new(|_, w, _| {
        if !w.global::<KeymapBridge>().get_status().is_empty() {
            return false;
        }
        headless::press(Key::Escape);
        true
    })));
    stages.push(("back to chat", Box::new(|_, w, _| w.get_overlay().is_empty())));
}
