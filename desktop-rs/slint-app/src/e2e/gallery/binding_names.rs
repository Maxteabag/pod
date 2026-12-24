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
            if editor.get_contexts().row_data(editor.get_context_index() as usize).as_deref() != Some(crate::keymap::context_name(scope).as_str()) {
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
            if query == "open" {
                check(
                    b.get_rows().iter().any(|r| r.action == "artifact-expand"),
                    "open still finds the floating player in every language",
                );
            }
            let first = crate::keymap::actions().into_iter().find(|(_, short)| short.to_lowercase() == query);
            if let Some((action, _)) = first {
                check(
                    b.get_rows().row_data(0).is_some_and(|r| r.current && r.action == action),
                    &format!("{name} keeps the first exact shortcut match"),
                );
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
                row.label, row.keys, b.get_context_index(), b.get_status());
            shot(&out, name);
            if capture {
                headless::press(Key::Escape);
            }
            true
        })));
    }
    stages.push(("search for the localized short name", Box::new(|_, _, _| {
        let actions = crate::keymap::actions();
        let Some((_, short)) = actions.iter().find(|(id, _)| *id == "profile-left") else {
            check(false, "profile choice action is available");
            return true;
        };
        headless::press("/");
        headless::type_text(short);
        headless::press(Key::Return);
        true
    })));
    stages.push(("verify shortcut aliases", Box::new(|_, w, _| {
        let b = w.global::<KeymapBridge>();
        let rows = b.get_rows();
        check(
            rows.row_data(0).is_some_and(|r| r.current && r.action == "profile-left")
                && rows.row_data(1).is_some_and(|r| r.action == "profile-right"),
            "localized short name keeps both profile choices first",
        );
        // Exercise the search field with the names shown before translation.
        for (query, target) in [
            ("workspace menu", "workspace-menu"),
            ("move pane left", "move-pane-left"),
            ("move pane right", "move-pane-right"),
            ("move pane up", "move-pane-up"),
            ("move pane down", "move-pane-down"),
            ("chat artifacts", "chat-artifacts"),
            ("search chats", "agent-search"),
            ("choose model", "model-picker"),
            ("flip split", "toggle-split"),
            ("open in floating player", "artifact-expand"),
            ("snooze chat until later today", "snooze-chat-today"),
        ] {
            b.invoke_filter_edited(query.into());
            check(
                b.get_rows().row_data(0).is_some_and(|r| r.current && r.action == target),
                &format!("former English name finds {target}"),
            );
        }
        true
    })));
    stages.push(("close shortcuts", Box::new(|_, w, _| {
        if !w.global::<KeymapBridge>().get_status().is_empty() {
            return false;
        }
        headless::press(Key::Escape);
        true
    })));
    stages.push(("back to chat", Box::new(|_, w, _| w.get_overlay().is_empty())));
}
