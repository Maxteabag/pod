//! Read the keyboard reference with default, reassigned and missing shortcuts.
use super::*;
use crate::{DialogsBridge, commands, keymap};
use slint::platform::Key;

fn bindings(case: &str) -> keymap::Overrides {
    let mut map = keymap::Overrides::new();
    for action in ["switcher", "edit-keymap"] {
        if case == action || matches!(case, "neither" | "custom") {
            for key in keymap::keys_in("pane", action, &map) {
                map = keymap::remove(&map, action, "pane", &key);
            }
        }
    }
    if case == "custom" {
        for (action, key) in [
            ("switcher", "Alt+F8"),
            ("edit-keymap", "Ctrl+Alt+Shift+F9"),
            ("stop-agent", "Ctrl+Alt+Shift+F6"),
            ("artifact-stop", "Ctrl+Alt+Shift+F7 Ctrl+Alt+Shift+F7"),
        ] {
            map = keymap::add(&map, action, "pane", key).expect("valid gallery shortcut");
        }
    }
    map
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    for (case, top, bottom) in [
        ("composer", "help-01-composer", "help-02-composer-end"),
        ("pane", "help-03-chat", "help-04-chat-end"),
        ("custom", "help-05-custom", "help-06-custom-end"),
        ("switcher", "help-07-no-commands", "help-08-no-commands-end"),
        ("edit-keymap", "help-09-no-editor", "help-10-no-editor-end"),
        ("neither", "help-11-neither", "help-12-neither-end"),
    ] {
        let focus = if case == "composer" { "composer" } else { "pane" };
        stages.push(("prepare help shortcuts", Box::new(move |app, w, _| {
            if !w.get_overlay().is_empty() {
                return false;
            }
            commands::save_overrides(app, &bindings(case));
            commands::refresh_keys(app, w);
            if focus == "composer" {
                app.focus_composer();
            } else {
                app.focus_transcript();
            }
            true
        })));
        stages.push(("open contextual help", Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(250) || commands::context(app, w) != focus {
                return false;
            }
            let map = commands::overrides(app);
            let editor = keymap::keys_in(focus, "edit-keymap", &map);
            let commands = keymap::keys_in(focus, "switcher", &map);
            println!("help map {case} editor={editor:?} commands={commands:?}");
            check(editor.is_empty() == matches!(case, "edit-keymap" | "neither"), &format!("{case} editor binding"));
            check(commands.is_empty() == matches!(case, "switcher" | "neither"), &format!("{case} command binding"));
            run_command(w, "help-keys");
            true
        })));
        for (name, last) in [(top, false), (bottom, true)] {
            let out = out.to_owned();
            stages.push((name, Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(350) || w.get_overlay() != "help" {
                    return false;
                }
                let dialog = w.global::<DialogsBridge>();
                let groups = dialog.get_help_groups();
                check(groups.row_count() > 0, &format!("{name} contains keyboard groups"));
                if last {
                    sheets::page(w, Key::End, false);
                    let footer = dialog.get_help_footer();
                    println!("help footer {case} {footer}");
                    let editor = !matches!(case, "edit-keymap" | "neither");
                    let commands = !matches!(case, "switcher" | "neither");
                    let editor_key = if case == "custom" { "Ctrl+Alt+Shift+F9" } else { "Ctrl+Alt+," };
                    let command_key = if case == "custom" { "Alt+F8" } else { "Ctrl+K" };
                    check(
                        footer.split('·').count() == 1 + usize::from(editor) + usize::from(commands)
                            && footer.contains(keymap::display(editor_key).as_str()) == editor
                            && footer.contains(keymap::display(command_key).as_str()) == commands
                            && footer.contains('?'),
                        &format!("{case} footer follows active bindings"),
                    );
                    if case == "custom" {
                        let mut keys = Vec::new();
                        for group in groups.iter() {
                            for item in group.items.iter() {
                                keys.push((item.keys.to_string(), item.label.to_string()));
                            }
                        }
                        let playback = keymap::editor_label("artifact-stop").expect("playback action");
                        let double = keymap::display("Ctrl+Alt+Shift+F7 Ctrl+Alt+Shift+F7");
                        check(
                            keys.contains(&(double, playback))
                                && keys.iter().filter(|(k, _)| k.contains("Alt+F8")).count() == 1
                                && keys.iter().filter(|(k, _)| k.contains("Shift+F6")).count() == 1,
                            "custom help distinguishes playback and avoids repeated rows",
                        );
                    }
                } else {
                    println!("help title {case} {}", dialog.get_help_title());
                    for group in groups.iter() {
                        for item in group.items.iter() {
                            println!("help row {case} {} | {} | {}", group.title, item.keys, item.label);
                        }
                    }
                }
                shot(&out, name);
                headless::press(if last { Key::Escape } else { Key::End });
                true
            })));
        }
        stages.push(("return from help", Box::new(move |app, w, _| {
            if !w.get_overlay().is_empty() || commands::context(app, w) != focus {
                return false;
            }
            check(true, &format!("{case} help restores {focus} focus"));
            true
        })));
    }
    stages.push(("restore default keys", Box::new(|app, w, _| {
        commands::save_overrides(app, &keymap::Overrides::new());
        commands::refresh_keys(app, w);
        true
    })));
}
