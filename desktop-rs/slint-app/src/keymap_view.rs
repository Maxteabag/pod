//! The key bindings editor (Ctrl+Alt+,): every action's keys in one
//! context at a time, all from the keyboard. Up/Down move between actions,
//! Left/Right between contexts, Enter captures a key to add (the same key
//! twice quickly is a double press), Delete takes one away, R resets the
//! action there, / finds an action. The buttons move all keys to and from
//! a file. A key
//! another action has is shown as a clash: Enter takes it over.

use std::cell::RefCell;

use clarp_core::tr;
use slint::ComponentHandle;

use crate::keymap::{self, CONTEXTS, Refusal};
use crate::{App, AppWindow, KeymapRow};

/// Rows the dialog shows at once, around the current one.
const VISIBLE: usize = 12;

#[derive(Default)]
struct Editor {
    context: usize,
    /// Into the filtered actions.
    current: usize,
    filter: String,
    filtering: bool,
    /// Waiting for the key to add; the first press, waiting for a second.
    capturing: bool,
    captured: Option<String>,
    /// A key another action has, for Enter to take over.
    clash: Option<String>,
    /// Delete on an action with several keys: a digit picks which.
    deleting: bool,
    status: String,
    error: String,
}

thread_local! {
    static STATE: RefCell<Editor> = RefCell::new(Editor::default());
    static CAPTURE_TIMER: slint::Timer = slint::Timer::default();
}

fn window_ms(app: &App) -> std::time::Duration {
    keymap::double_press_window(app.engine.borrow().settings().get("keymap/doublePressMs").and_then(serde_json::Value::as_i64))
}

/// Previously shown in English in all languages. Keep the old searches
/// when the words cannot already be found through the dashed action ID.
fn former_search_label(action: &str) -> &'static str {
    match action {
        "snooze-chat-today" => "snooze chat until later today",
        "agent-search" => "search chats",
        "model-picker" => "choose model",
        "toggle-split" => "flip split",
        "artifact-expand" => "open in floating player",
        _ => "",
    }
}

/// The actions `filter` finds: by their label in the app's language, by
/// their English command name, or by their id. Direct label/action matches
/// sort ahead of secondary catalogue descriptions while preserving default
/// order within each tier.
fn filtered(filter: &str) -> Vec<(&'static str, String)> {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return keymap::actions()
            .into_iter()
            .map(|(action, short)| (action, keymap::editor_label(action).unwrap_or(short)))
            .collect();
    }
    let dashed = filter.replace(' ', "-");
    let mut matched: Vec<(u8, (&'static str, String))> = keymap::actions()
        .into_iter()
        .filter_map(|(action, short)| {
            // Keep exact shortcut-bar names ahead of partial matches so a
            // longer editor label does not change the first keyboard result.
            let title = keymap::editor_label(action);
            let compact = title.as_ref().map(|_| short.to_lowercase());
            let alias = compact.as_deref().unwrap_or_else(|| former_search_label(action));
            let label = title.unwrap_or(short);
            let lower = label.to_lowercase();
            let rank = if lower == filter || alias == filter || action == dashed {
                0
            } else if lower.contains(&filter) || action.contains(&dashed)
                || alias.contains(&filter)
            {
                1
            } else if crate::catalogue::find(action)
                .is_some_and(|e| e.label.to_lowercase().contains(&filter))
            {
                2
            } else {
                return None;
            };
            Some((rank, (action, label)))
        })
        .collect();
    matched.sort_by_key(|(rank, _)| *rank);
    matched.into_iter().map(|(_, item)| item).collect()
}

fn context_of(editor: &Editor) -> &'static str {
    CONTEXTS[editor.context.min(CONTEXTS.len() - 1)].0
}

fn current_action(editor: &Editor) -> Option<&'static str> {
    filtered(&editor.filter).get(editor.current).map(|(a, _)| *a)
}

pub fn open(app: &App, window: &AppWindow) {
    STATE.with(|s| *s.borrow_mut() = Editor::default());
    CAPTURE_TIMER.with(slint::Timer::stop);
    crate::commands::open_overlay(app, window, "keymap");
    window.invoke_open_keymap();
    render(app, window);
}

/// Shows the editor's state: the actions around the current one with
/// their keys in the chosen context.
pub fn render(app: &App, window: &AppWindow) {
    let overrides = crate::commands::overrides(app);
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        let actions = filtered(&editor.filter);
        editor.current = editor.current.min(actions.len().saturating_sub(1));
        let context = context_of(&editor);
        let rows: Vec<KeymapRow> = actions
            .iter()
            .enumerate()
            .map(|(index, (action, label))| {
                let caps: Vec<slint::SharedString> = keymap::keys_in(context, action, &overrides)
                    .iter()
                    .map(|k| keymap::display(k).into())
                    .collect();
                KeymapRow {
                    action: (*action).into(),
                    label: label.as_str().into(),
                    // i18n: key-binding editor, in place of the keys of an action that has none
                    keys: if caps.is_empty() {
                        tr!("Not set").into()
                    } else {
                        caps.join(clarp_core::text::list_comma()).into()
                    },
                    caps: caps.as_slice().into(),
                    custom: keymap::customised(&overrides, action, context),
                    current: index == editor.current,
                }
            })
            .collect();
        let bridge = window.global::<crate::KeymapBridge>();
        crate::model_sync::sync_model_rc(&bridge.get_rows(), rows, |m| bridge.set_rows(m));
        bridge.set_current(editor.current as i32);
        let names: Vec<slint::SharedString> = CONTEXTS.iter().map(|(id, _)| keymap::context_name(id).into()).collect();
        crate::model_sync::sync_model_rc(&bridge.get_contexts(), names, |m| bridge.set_contexts(m));
        bridge.set_context_index(editor.context.min(CONTEXTS.len() - 1) as i32);
        bridge.set_changes(overrides.len() as i32);
        bridge.set_filtering(editor.filtering);
        bridge.set_filter(editor.filter.as_str().into());
        bridge.set_status(editor.status.clone().into());
        bridge.set_error(editor.error.clone().into());
    });
    crate::commands::show_hints(app, window);
}

/// The shortcut bar while the editor is open: only the keys that do
/// something now.
pub fn hints(app: &App, window: &AppWindow) -> Vec<(String, String)> {
    let pair = |k: &str, l: String| (k.to_owned(), l);
    if window.get_keymap_typing() {
        // i18n: key-binding editor, shortcut bar while the search field is typed in: Esc goes back to the list of actions
        return vec![pair("Esc", tr!("Back to the actions"))];
    }
    let overrides = crate::commands::overrides(app);
    STATE.with(|s| {
        let editor = s.borrow();
        if editor.capturing {
            return vec![
                // i18n: key-binding editor, shortcut bar while waiting for the key to bind; pressing it twice quickly binds a double press
                pair("", tr!("Press the key, twice quickly for a double press")),
                // i18n: key-binding editor, shortcut bar: Esc cancels (verb)
                pair("Esc", tr!("verb" => "Cancel")),
            ];
        }
        if editor.clash.is_some() {
            return vec![
                // i18n: key-binding editor, shortcut bar when the key belongs to another action: Enter moves it to this action
                pair("Enter", tr!("Take it over")),
                // i18n: key-binding editor, shortcut bar when the key belongs to another action: Esc leaves it with that action
                pair("Esc", tr!("Keep it there")),
            ];
        }
        if editor.deleting {
            return vec![
                // i18n: key-binding editor, shortcut bar while choosing which key to delete by its number
                pair("1-9", tr!("Delete that key")),
                // i18n: key-binding editor, shortcut bar: Esc cancels (verb)
                pair("Esc", tr!("verb" => "Cancel")),
            ];
        }
        if editor.filtering {
            return vec![
                // i18n: key-binding editor, shortcut bar while typing a filter: Enter ends the filtering (OS term "Done")
                pair("Enter", tr!("Done")),
                // i18n: key-binding editor, shortcut bar while typing a filter: Esc empties the filter (verb)
                pair("Esc", tr!("verb" => "Clear")),
            ];
        }
        let context = context_of(&editor);
        let action = current_action(&editor);
        let mut out = vec![
            // i18n: key-binding editor, shortcut bar: the arrows move between actions (noun)
            pair("Up/Down", tr!("Action")),
            // i18n: key-binding editor, shortcut bar: the arrows move between key contexts, where a key works (noun)
            pair("Left/Right", tr!("Context")),
            // i18n: key-binding editor, shortcut bar: Enter adds a key to the action (verb phrase)
            pair("Enter", tr!("Add key")),
        ];
        if action.is_some_and(|a| !keymap::keys_in(context, a, &overrides).is_empty()) {
            // i18n: key-binding editor, shortcut bar: Del removes a key from the action (verb phrase)
            out.push(pair("Del", tr!("Delete key")));
        }
        if action.is_some_and(|a| keymap::customised(&overrides, a, context)) {
            // i18n: key-binding editor, shortcut bar: R puts the action's default keys back (verb)
            out.push(pair("R", tr!("verb" => "Reset")));
        }
        out.extend([
            // i18n: key-binding editor, shortcut bar: / filters the actions (verb)
            pair("/", tr!("verb" => "Find")),
            // i18n: key-binding editor, shortcut bar: Esc closes the editor (verb)
            pair("Esc", tr!("verb" => "Close")),
        ]);
        out
    })
}

fn save(app: &App, window: &AppWindow, overrides: &keymap::Overrides) {
    crate::commands::save_overrides(app, overrides);
    crate::commands::refresh_keys(app, window);
}

/// Adds the captured key to the current action, or says why not.
fn commit(app: &App, window: &AppWindow, key: &str) {
    CAPTURE_TIMER.with(slint::Timer::stop);
    let target = STATE.with(|s| {
        let mut editor = s.borrow_mut();
        editor.capturing = false;
        editor.captured = None;
        current_action(&editor).map(|a| (a, context_of(&editor)))
    });
    let Some((action, context)) = target else { return render(app, window) };
    let (status, error, clash) = match keymap::add(&crate::commands::overrides(app), action, context, key) {
        Ok(next) => {
            save(app, window, &next);
            (runs(key, action, context), String::new(), None)
        }
        // i18n: key-binding editor, error when the key belongs to another action; {} is "<key> is assigned to <action> (<context>)"; Enter and Esc are keys
        Err(refusal @ Refusal::Clash(_)) => (String::new(), tr!("{}. Enter to reassign, Esc to cancel.", refusal), Some(key.to_owned())),
        Err(refusal) => (String::new(), refusal.to_string(), None),
    };
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        (editor.status, editor.error, editor.clash) = (status, error, clash);
    });
    render(app, window);
}

fn label(action: &str) -> String {
    keymap::editor_label(action).unwrap_or_else(|| {
        keymap::actions().into_iter().find(|(a, _)| *a == action).map_or_else(String::new, |(_, l)| l)
    })
}

/// Show the new binding with the context name in parentheses.
fn runs(key: &str, action: &str, context: &str) -> String {
    // i18n: key-binding editor, status after a key is bound; {0} the key, {1} the action's name, {2} the key context's name
    tr!("{0} now runs {1} ({2})", keymap::display(key), label(action), keymap::context_name(context))
}

/// A key while the editor is open: true when the editor used it.
pub fn key(app: &App, window: &AppWindow, text: &str, chord: &str, plain: bool) -> bool {
    if window.get_keymap_typing() {
        if chord != "Escape" {
            return false;
        }
        window.invoke_keymap_focus_list();
        render(app, window);
        return true;
    }
    let overrides = crate::commands::overrides(app);
    let mut editor = STATE.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let mut close = false;
    let mut add_now: Option<String> = None;
    if editor.capturing {
        match editor.captured.take() {
            None if chord == "Escape" => {
                editor.capturing = false;
                editor.status.clear();
            }
            None => {
                editor.captured = Some(chord.to_owned());
                // i18n: key-binding editor, status after the first press; {0} the key pressed, {1} the double press of it (e.g. "Right ×2")
                editor.status = tr!("{0}… press it again for {1}", keymap::display(chord), keymap::display(&format!("{chord} {chord}")));
                CAPTURE_TIMER.with(|timer| {
                    timer.start(slint::TimerMode::SingleShot, window_ms(app), || {
                        let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
                        let first = STATE.with(|s| s.borrow().captured.clone());
                        if let Some(first) = first {
                            commit(&app, &window, &first);
                        }
                    });
                });
            }
            // The same key again in time: a double press. Another key ends
            // the capture with the first.
            Some(first) if first == chord => add_now = Some(format!("{first} {first}")),
            Some(first) => add_now = Some(first),
        }
    } else if let Some(key) = editor.clash.take() {
        editor.error.clear();
        if chord == "Return"
            && let Some(action) = current_action(&editor)
        {
            match keymap::take_over(&overrides, action, context_of(&editor), &key) {
                Ok(next) => {
                    save(app, window, &next);
                    editor.status = runs(&key, action, context_of(&editor));
                }
                Err(error) => editor.error = error,
            }
        }
    } else if editor.deleting {
        editor.deleting = false;
        editor.status.clear();
        if let (Some(action), Ok(n @ 1..=9)) = (current_action(&editor), chord.parse::<usize>()) {
            let context = context_of(&editor);
            if let Some(key) = keymap::keys_in(context, action, &overrides).get(n - 1) {
                save(app, window, &keymap::remove(&overrides, action, context, key));
            }
        }
    } else if editor.filtering {
        match chord {
            "Escape" => {
                editor.filter.clear();
                editor.filtering = false;
            }
            "Return" | "Down" | "Up" => editor.filtering = false,
            "Backspace" => {
                editor.filter.pop();
            }
            _ if plain && text.chars().count() == 1 && !text.chars().any(char::is_control) => editor.filter += text,
            _ => {}
        }
        editor.current = 0;
    } else {
        editor.status.clear();
        editor.error.clear();
        let count = filtered(&editor.filter).len();
        let context = context_of(&editor);
        let action = current_action(&editor);
        match chord {
            "Down" => editor.current = (editor.current + 1).min(count.saturating_sub(1)),
            "Up" => editor.current = editor.current.saturating_sub(1),
            "PageDown" => editor.current = (editor.current + VISIBLE).min(count.saturating_sub(1)),
            "PageUp" => editor.current = editor.current.saturating_sub(VISIBLE),
            "Home" => editor.current = 0,
            "End" => editor.current = count.saturating_sub(1),
            "Right" => editor.context = (editor.context + 1) % CONTEXTS.len(),
            "Left" => editor.context = (editor.context + CONTEXTS.len() - 1) % CONTEXTS.len(),
            "Return" | "A" if action.is_some() => {
                editor.capturing = true;
                // i18n: key-binding editor, status while waiting for a key; {0} the action's name, {1} the key context's name
                editor.status = tr!("Press a key for {0} ({1})", label(action.unwrap_or_default()), keymap::context_name(context));
            }
            "Delete" | "D" => {
                if let Some(action) = action {
                    let keys = keymap::keys_in(context, action, &overrides);
                    match keys.as_slice() {
                        [] => {}
                        [only] => save(app, window, &keymap::remove(&overrides, action, context, only)),
                        many => {
                            editor.deleting = true;
                            let list: Vec<String> = many.iter().take(9).enumerate().map(|(i, k)| format!("{} {}", i + 1, keymap::display(k))).collect();
                            // i18n: key-binding editor, asks which of the action's keys to delete; {} lists them as "1 Ctrl+J, 2 N"
                            editor.status = tr!("Delete which? {}", list.join(clarp_core::text::list_comma()));
                        }
                    }
                }
            }
            "R" => {
                if let Some(action) = action.filter(|a| keymap::customised(&overrides, a, context)) {
                    save(app, window, &keymap::reset(&overrides, action, context));
                    // i18n: key-binding editor, status after a reset; {0} the action's name, {1} the key context's name
                    editor.status = tr!("Restored default shortcuts for {0} ({1})", label(action), keymap::context_name(context));
                }
            }
            "/" => {
                editor.filtering = true;
                editor.filter.clear();
                editor.current = 0;
            }
            "Escape" => close = true,
            _ => {}
        }
    }
    STATE.with(|s| *s.borrow_mut() = editor);
    if let Some(key) = add_now {
        commit(app, window, &key);
    } else if close {
        crate::commands::close_overlay(app, window);
    } else {
        render(app, window);
    }
    true
}

/// A row clicked: it becomes the current one.
pub fn clicked(app: &App, window: &AppWindow, action: &str) {
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        if let Some(index) = filtered(&editor.filter).iter().position(|(a, _)| *a == action) {
            editor.current = index;
        }
    });
    render(app, window);
}

/// Clicking a row starts capturing a new key for that action in the active context.
pub fn rebind(app: &App, window: &AppWindow, action: &str) {
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        let list = filtered(&editor.filter);
        if let Some(index) = list.iter().position(|(a, _)| *a == action) {
            editor.current = index;
            editor.filtering = false;
            editor.capturing = true;
            editor.captured = None;
            editor.clash = None;
            editor.deleting = false;
            editor.error.clear();
            let context = context_of(&editor);
            // i18n: Keyboard shortcut editor, prompt while capturing a shortcut, item zero is the action and item one is its context
            editor.status = tr!("Press a key for {0} ({1})", label(action), keymap::context_name(context));
        }
    });
    render(app, window);
}

/// Shows the keys of the place chosen in the menu.
pub fn choose_context(app: &App, window: &AppWindow, index: i32) {
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        editor.capturing = false;
        editor.captured = None;
        editor.clash = None;
        editor.deleting = false;
        editor.status.clear();
        editor.error.clear();
        editor.context = usize::try_from(index).unwrap_or_default().min(CONTEXTS.len() - 1);
    });
    render(app, window);
}

/// Filters the bindings list from the visible search box.
pub fn set_filter(app: &App, window: &AppWindow, text: &str) {
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        editor.filter = text.to_owned();
        editor.filtering = false;
        editor.current = 0;
        editor.capturing = false;
        editor.captured = None;
        editor.clash = None;
        editor.deleting = false;
        editor.status.clear();
        editor.error.clear();
    });
    render(app, window);
}

/// The keys imported (or reset): the rows show them.
pub fn imported(app: &App, window: &AppWindow) {
    crate::commands::refresh_keys(app, window);
    report(app, window, String::new(), String::new());
}

/// What came of an import or export, under the rows.
pub fn report(app: &App, window: &AppWindow, status: String, error: String) {
    CAPTURE_TIMER.with(slint::Timer::stop);
    STATE.with(|s| {
        let mut editor = s.borrow_mut();
        (editor.capturing, editor.captured, editor.clash, editor.deleting) = (false, None, None, false);
        (editor.status, editor.error) = (status, error);
    });
    render(app, window);
}

/// Back on the window's thread, if the editor is still open.
fn settle(then: impl FnOnce(&App, &AppWindow) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && window.get_overlay() == "keymap"
        {
            then(&app, &window);
        }
    });
}

/// Asks for a file and takes the key bindings in it. The chooser is the
/// desktop's portal dialog, off the window's thread.
pub fn import_file(app: &App) {
    app.engine.borrow().runtime().spawn_blocking(|| {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() else { return };
        let text = std::fs::read_to_string(&path);
        settle(move |app, window| match text {
            Ok(text) => crate::commands::keymap_import(app, window, &text),
            // i18n: key-binding editor, error: the chosen file could not be opened
            Err(_) => report(app, window, String::new(), tr!("The file could not be read.")),
        });
    });
}

/// Asks where to save, and writes the key bindings there.
pub fn export_file(app: &App) {
    let text = keymap::export(&crate::commands::overrides(app));
    app.engine.borrow().runtime().spawn_blocking(move || {
        let Some(path) = rfd::FileDialog::new().set_file_name("key-bindings.json").save_file() else { return };
        let written = std::fs::write(&path, text);
        settle(move |app, window| match written {
            // i18n: key-binding editor, status after the keys were written to a file
            Ok(()) => report(app, window, tr!("Key bindings saved."), String::new()),
            // i18n: key-binding editor, error: the key bindings could not be written to the chosen file
            Err(_) => report(app, window, String::new(), tr!("The file could not be saved.")),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_names_distinguish_actions_and_keep_short_label_search() {
        let rows = filtered("");
        let labels: std::collections::HashSet<_> = rows.iter().map(|(_, name)| name).collect();
        assert_eq!(labels.len(), rows.len());
        for (action, title) in [("profile-left", "Previous profile option"), ("profile-right", "Next profile option")] {
            assert_eq!(label(action), title);
            assert!(filtered("change").iter().any(|(id, name)| *id == action && name == title));
            assert_eq!(filtered(title).first().map(|(id, _)| *id), Some(action));
        }
        assert_eq!(filtered("agent-next")[0].0, "agent-next");
        assert_eq!(filtered("next agent")[0].0, "next-agent");
    }

    #[test]
    fn exact_short_names_keep_the_first_keyboard_result() {
        for (query, first) in [
            ("next", "agent-next"),
            ("previous", "agent-previous"),
            ("open", "artifact-open"),
            ("CHANGE", "profile-left"),
            ("next card", "artifact-next"),
        ] {
            assert_eq!(filtered(query).first().map(|row| row.0), Some(first), "{query}");
        }
        assert_eq!(filtered("next profile option")[0].0, "profile-right");
    }

    #[test]
    fn find_matches_labels_and_action_names() {
        assert_eq!(filtered("next agent").first().map(|(a, _)| *a), Some("next-agent"));
        assert_eq!(filtered("NEXT AGENT").first().map(|(a, _)| *a), Some("next-agent"));
        assert!(filtered("split-right").iter().any(|(a, _)| *a == "split-right"));
        assert_eq!(filtered("").len(), keymap::actions().len());
        assert_eq!(filtered(" next agent "), filtered("next agent"));
        assert!(filtered("zzz-no-such-action").is_empty());
    }
}
