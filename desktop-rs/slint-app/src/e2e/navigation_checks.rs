use super::*;

mod compact;
mod transition;

// For a chat with no messages the preview falls back to the status.
// Both model fields remain valid, but only one line should be on screen.
pub(super) fn check_busy_preview(window: &crate::AppWindow, session: &str, text: &str) {
    check_sidebar_text(window, session, text, false);
}

// A normal message preview may elide. Activity and queue labels must fit in full.
pub(super) fn check_sidebar_text(window: &crate::AppWindow, session: &str, text: &str, preview: bool) {
    use i_slint_core::{
        item_tree::ItemRc,
        window::WindowInner,
    };
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let row = chrome_layout_checks::descendant(&root, &format!("sidebar-row:{session}"));
    let Some(row) = row else {
        return check(false, &format!("missing sidebar row for {session}"));
    };
    let labels = sidebar_labels(&row, text);
    let natural = gallery::options::text_size(&row, text);
    let row_rect = row_overlap_checks::rect(&row);
    let fits = if preview && window.get_explorer_compact() {
        labels.is_empty()
    } else {
        matches!(labels.as_slice(), [area] if within(area, &row_rect) && natural.is_some_and(
            |(width, height)| width > 0. && area.2 + 0.5 >= (if preview { width.min(48.) } else { width })
                && area.3 + 0.5 >= height
        ))
    };
    check(fits, &format!("{session} sidebar text {text:?} requires {natural:?} in {labels:?}"));
}

pub(super) fn sidebar_labels(row: &i_slint_core::item_tree::ItemRc, text: &str) -> Vec<Rect> {
    use i_slint_core::items::{ComplexText, SimpleText};
    let mut labels = vec![];
    row_overlap_checks::visit(row, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        let label = item.downcast::<SimpleText>().map(|t| t.as_pin_ref().text())
            .or_else(|| item.downcast::<ComplexText>().map(|t| t.as_pin_ref().text()));
        if label.is_some_and(|t| t == text) {
            labels.push(row_overlap_checks::rect(item));
        }
        false
    });
    labels
}

/// `--check lifecycle --out DIR`: Relaunch (profile or overview) opens the
/// Start dialog replacing the agent; it relaunches fresh, and forks a past
/// conversation of the same folder.
pub(super) fn lifecycle_check(out: String) {
    use crate::StartAgent;
    let out2 = out.clone();
    let catalog = serde_json::json!({"providers": {
        "codex": {"label": "Codex", "sort_index": 1, "supports_resume": true, "supports_fork": true, "models": [{"id": "gpt-5", "label": "GPT-5"}]},
    }});
    fn created() -> Vec<serde_json::Value> {
        posts("/agents").into_iter().map(|r| r["body"].clone()).collect()
    }
    let stages: Vec<Stage> = vec![
        ("ready", Box::new(move |app, _window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            check(control("/__control/catalog", &catalog).is_ok(), "the Host's Codex can resume and fork");
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        })),
        ("relaunch", Box::new(|app, window, _| {
            if app.engine.borrow().connection_state() != "live" || !app.engine.borrow().backend_supports_fork("codex") {
                return false;
            }
            app.engine.borrow_mut().select("mike");
            crate::pump();
            check(crate::commands::run(&app_now(), window, "relaunch-agent"), "Relaunch runs");
            true
        })),
        (
            "start dialog",
            Box::new(|_, window, _| {
                let start = window.global::<StartAgent>();
                if window.get_overlay() != "start-agent" || !start.get_can_start() {
                    return false;
                }
                check(
                    start.get_relaunch() && start.get_name() == "Mike",
                    &format!(
                        "Relaunch opens the Start dialog for Mike: {}",
                        start.get_name()
                    ),
                );
                check(start.get_can_fork(), "Codex offers fork");
                start.set_workspace("/tmp".into());
                start.invoke_workspace_edited("/tmp".into());
                true
            }),
        ),
        (
            "submit the confirmed workspace",
            Box::new(move |_, window, elapsed| {
                let start = window.global::<StartAgent>();
                if elapsed < Duration::from_millis(200)
                    || window.get_overlay() != "start-agent"
                    || !start.get_can_start()
                    || start.get_workspace() != "/tmp"
                {
                    return false;
                }
                shot(&out2, "lifecycle-01-relaunch");
                start.invoke_start();
                true
            }),
        ),
        (
            "fresh",
            Box::new(|_, window, _| {
                if !window.get_overlay().is_empty() {
                    return false;
                }
                let Some(body) = created().pop() else {
                    return false;
                };
                check(
                    body["replace_sid"] == "mike"
                        && body["cwd"] == "/tmp"
                        && body.get("fork_session_id").is_none()
                        && body.get("resume_session_id").is_none(),
                    &format!("it relaunches Mike fresh, replacing the old session: {body}"),
                );
                check(
                    crate::commands::run(
                        &app_now(),
                        &crate::window().expect("window"),
                        "relaunch-agent",
                    ),
                    "Relaunch again",
                );
                true
            }),
        ),
        ("fork mode", Box::new(|_, window, elapsed| {
            let start = window.global::<StartAgent>();
            if window.get_overlay() != "start-agent" || elapsed < Duration::from_millis(200) {
                return false;
            }
            start.set_workspace("/tmp".into());
            start.invoke_workspace_edited("/tmp".into());
            start.invoke_mode_chosen("fork".into());
            true
        })),
        ("past sessions", Box::new(|_, window, _| {
            let start = window.global::<StartAgent>();
            if start.get_past_sessions().row_count() == 0 {
                return false;
            }
            start.invoke_past_chosen(0);
            start.invoke_start();
            true
        })),
        ("forked", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() { return false; }
            let bodies = created();
            let Some(body) = bodies.iter().find(|b| b.get("fork_session_id").is_some()) else { return false };
            check(body["fork_session_id"] == "old-1" && body["replace_sid"].as_str().is_some_and(|s| s.starts_with("mike")), &format!("fork starts from the chosen past conversation: {body}"));
            check(crate::commands::run(&app_now(), window, "relaunch-agent"), "Relaunch after the completed fork");
            true
        })),
        ("resume mode", Box::new(|_, window, elapsed| {
            let start = window.global::<StartAgent>();
            if window.get_overlay() != "start-agent" || elapsed < Duration::from_millis(200) {
                return false;
            }
            start.set_workspace("/tmp".into());
            start.invoke_workspace_edited("/tmp".into());
            start.invoke_mode_chosen("resume".into());
            true
        })),
        ("resume past", Box::new(|_, window, _| {
            let start = window.global::<StartAgent>();
            if start.get_past_sessions().row_count() == 0 {
                return false;
            }
            start.invoke_past_chosen(0);
            start.invoke_start();
            true
        })),
        ("resumed", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() { return false; }
            let Some(body) = created().into_iter().find(|b| b.get("resume_session_id").is_some()) else { return false };
            check(created().len() == 3 && body["cwd"] == "/tmp" && body["resume_session_id"] == "old-1", &format!("resume reopens the chosen past conversation: {body}"));
            true
        })),
    ];
    run_stages(stages);
}

/// `--check narration --out DIR`: with plain-English tools on, an open tool
/// call shows the Host's explanation in place of the raw call.
pub(super) fn narration_check(out: String) {
    let out2 = out.clone();
    let turns = serde_json::json!({"session": "rachel", "turns": [
        {"id": "n1", "role": "user", "text": "List the files"},
        {"id": "n2", "role": "assistant", "text": "Here they are.",
         "tools": [{"id": "call-1", "name": "Bash", "summary": "ls the project", "command": "ls", "status": "completed"}]},
    ]});
    let stages: Vec<Stage> = vec![
        ("live", Box::new(move |app, window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            check(control("/__control/turns", &turns).is_ok(), "the Host has a reply with a tool call");
            check(crate::commands::run(&app_now(), window, "tool-narration"), "plain-English tools switch on");
            check(crate::commands::run(&app_now(), window, "setting:detail:3"), "at Plain English");
            true
        })),
        ("folded", Box::new(|_, window, _| {
            let Some(row) = rows(window).into_iter().find(|r| r.id == "n2") else { return false };
            window.invoke_toggle_activity(app_now().active_id(), row.id, row.group_id);
            true
        })),
        ("explained", Box::new(move |app, window, _| {
            let Some(row) = rows(window).into_iter().find(|r| r.id == "n2" && r.expanded) else { return false };
            let Some(tool) = row.tools.row_data(0) else { return false };
            if tool.explanation.is_empty() {
                return false;
            }
            check(tool.narrated && tool.explanation == "Explained: ls the project", &format!("the call is explained in plain English: {:?}", tool.explanation));
            check(app.engine.borrow().settings().integer("experiments/toolDetailLevel", 0) == 3, "the level is kept");
            shot(&out2, "narration-01");
            // A message's copy button puts its text on the clipboard.
            window.invoke_copy_message(app_now().active_id(), "n2".into());
            let copied = std::env::var_os("CLARP_TEST_CLIPBOARD").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            check(copied == "Here they are.", &format!("the copy button copies the message: {copied:?}"));
            true
        })),
    ];
    run_stages(stages);
}

/// `--check select-text --out DIR`: a message's select icon opens it as
/// plain text, Escape closes that, the command shows the whole chat under
/// who wrote each message, and Copy all copies it.
pub(super) fn select_text_check(out: String) {
    let turns = serde_json::json!({"session": "rachel", "turns": [
        {"id": "s1", "role": "user", "text": "Show me the plan"},
        {"id": "s2", "role": "assistant", "text": "Step one, then step two."},
    ]});
    let mut selected_frame = None;
    let stages: Vec<Stage> = vec![
        ("live", Box::new(move |app, _window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            check(control("/__control/turns", &turns).is_ok(), "the Host has a short chat");
            true
        })),
        ("loaded", Box::new(|_, window, _| {
            if !rows(window).iter().any(|r| r.id == "s2") {
                return false;
            }
            use i_slint_core::{input::FocusReason, items::{ItemRc, TextInput}, window::WindowInner};
            let inner = WindowInner::from_pub(window.window());
            let mut field = None;
            row_overlap_checks::visit(&ItemRc::new_root(inner.component()), &mut |item| {
                if item.is_visible() && item.downcast::<TextInput>().is_some_and(|input| {
                    input.as_pin_ref().read_only() && input.as_pin_ref().text() == "Step one, then step two."
                }) {
                    field = Some(item.clone());
                }
                field.is_some()
            });
            let Some(item) = field else { return false };
            inner.set_focus_item(&item, true, FocusReason::Programmatic);
            let input = item.downcast::<TextInput>().unwrap();
            input.as_pin_ref().set_selection_offsets(&inner.window_adapter(), &item, 8, 5);
            headless::injected_control("c");
            check(crate::platform::clipboard::text().as_deref() == Some("one"),
                "injected Ctrl+C copies a reverse selection from a read-only transcript TextInput");
            headless::injected_control("x");
            check(input.as_pin_ref().text() == "Step one, then step two.",
                "injected Ctrl+X cannot delete read-only text");
            true
        })),
        ("open selection", Box::new(|_, window, _| {
            window.invoke_select_message(app_now().active_id(), "s2".into());
            true
        })),
        ("message", Box::new(move |_, window, elapsed| {
            if window.get_overlay() != "select-text" || elapsed < Duration::from_millis(200) {
                return false;
            }
            // The dialog places the selection after its first layout. Wait
            // for the native range and a subsequent paint before capturing.
            if crate::platform::keyboard::focused_selected_text(window.window()).as_deref()
                != Some("Step one, then step two.")
            {
                selected_frame = None;
                return false;
            }
            let frame = headless::frames_drawn();
            if *selected_frame.get_or_insert(frame) == frame {
                headless::full_frame();
                return false;
            }
            let body = window.global::<crate::DialogsBridge>().get_select_body().to_string();
            check(body.contains("Show me the plan") && body.contains("Step one, then step two."), &format!("a message's select icon opens the whole chat, so a selection can reach the others: {body:?}"));
            let (from, to) = (window.global::<crate::DialogsBridge>().get_select_from() as usize, window.global::<crate::DialogsBridge>().get_select_to() as usize);
            check(body.get(from..to) == Some("Step one, then step two."), &format!("with that message selected: {:?}", body.get(from..to)));
            check(window.global::<crate::DialogsBridge>().get_select_title().starts_with("Select text"), "under a Select text title");
            // The isolated file must be the only destination. The old
            // double write also changed the headless backend's clipboard.
            use i_slint_core::platform::Clipboard::DefaultClipboard;
            use slint::platform::Key;
            let inner = i_slint_core::window::WindowInner::from_pub(window.window());
            let backend = inner.context().platform();
            let before = backend.clipboard_text(DefaultClipboard);
            let mut slowest = Duration::ZERO;
            for _ in 0..64 {
                let start = Instant::now();
                headless::press_with(&[Key::Control], "c");
                slowest = slowest.max(start.elapsed());
            }
            check(crate::platform::clipboard::text().as_deref() == body.get(from..to),
                &format!("64 Ctrl+C presses copy the selected message (slowest {slowest:?})"));
            for (modifiers, key) in [
                (&[Key::Control, Key::Shift][..], slint::SharedString::from("C")),
                (&[Key::Control][..], Key::Insert.into()),
            ] {
                crate::platform::clipboard::copy("before").unwrap();
                headless::press_with(modifiers, key);
                check(crate::platform::clipboard::text().as_deref() == body.get(from..to),
                    "the alternate copy chord copies the same selection");
            }
            for key in [slint::SharedString::from("c"), Key::Insert.into()] {
                crate::platform::clipboard::copy("before").unwrap();
                headless::injected_control(key);
                check(crate::platform::clipboard::text().as_deref() == body.get(from..to),
                    "injected Ctrl+C and Ctrl+Insert copy the focused read-only TextEdit selection immediately");
            }
            check(backend.clipboard_text(DefaultClipboard) == before,
                "copy never also publishes to the platform clipboard");
            shot(&out, "select-text-01");
            true
        })),
        ("close selection", Box::new(|_, _, _| {
            headless::press(slint::platform::Key::Escape);
            true
        })),
        ("closed", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            check(true, "Escape closes it");
            check(crate::commands::run(&app_now(), window, "select-text"), "the Select text command runs");
            true
        })),
        ("whole chat", Box::new(|_, window, _| {
            if window.get_overlay() != "select-text" {
                return false;
            }
            let body = window.global::<crate::DialogsBridge>().get_select_body().to_string();
            check(body.contains("You:\nShow me the plan") && body.contains("Step one, then step two."), &format!("the whole chat, each message under who wrote it: {body:?}"));
            check(window.global::<crate::DialogsBridge>().get_select_from() as usize == body.len() && window.global::<crate::DialogsBridge>().get_select_to() as usize == body.len(), "the caret at the latest, nothing selected");
            window.global::<crate::DialogsBridge>().invoke_select_copy_all();
            let copied = std::env::var_os("CLARP_TEST_CLIPBOARD").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            check(copied == body, &format!("Copy all copies all of it: {copied:?}"));
            headless::press(slint::platform::Key::Escape);
            true
        })),
        ("done", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            check(true, "and Escape closes the whole-chat page too");
            true
        })),
    ];
    run_stages(stages);
}

thread_local! {
    static PREVIEW_FROM: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static FROZEN_ORDER: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `--check sidebar --out DIR`: search and the Unread scope filter the
/// chats, finished helpers fold under their parent, an archived agent is
/// restored, and the pane header says what the agent runs. A working
/// agent's row shows its turn's running time instead of the last message's
/// time, ticking, and the last message's time again once idle (#354).
/// With the pointer over the list an older chat's news updates its row in
/// place, and the chat moves to the top once the pointer leaves (#826).
pub(super) fn sidebar_check(out: String) {
    use slint::platform::Key;
    let out1 = out.clone();
    let out2 = out.clone();
    let out3 = out.clone();
    let out4 = out.clone();
    let out5 = out.clone();
    let out6 = out.clone();
    let out7 = out.clone();
    let out8 = out.clone();
    let (out9, out10, out11) = (out.clone(), out.clone(), out.clone());
    // `session` gets activity newer than every chat in `order`.
    fn news(app: &crate::App, order: &[String], session: &str, text: &str) {
        let newest = order.iter().filter_map(|s| app.engine.borrow().roster().find(s).map(|a| a.last_activity)).max().unwrap_or(0);
        let news = serde_json::json!({"session": session, "set": {"last_activity": newest + 1000, "last_message": text}});
        check(control("/__control/agent", &news).is_ok(), &format!("{session} gets newer activity than the chat above it"));
    }
    fn previewing(window: &crate::AppWindow, session: &str, text: &str) -> bool {
        window.get_chats().iter().any(|r| r.session == session && r.preview.contains(text))
    }
    fn names(window: &crate::AppWindow) -> Vec<String> {
        window.get_chats().iter().map(|r| r.name.to_string()).collect()
    }
    fn sessions(window: &crate::AppWindow) -> Vec<String> {
        window.get_chats().iter().map(|r| r.session.to_string()).collect()
    }
    let mut stages: Vec<Stage> = vec![
        ("live", Box::new(|app, window, _| {
            if app.engine.borrow().conversation("rachel").is_none_or(|c| c.rows().is_empty()) || names(window).len() != 2 {
                return false;
            }
            // The agent-to-agent rooms' row counts the rooms, never a 0
            // above the chats (#846).
            let rooms = {
                use i_slint_backend_testing::ElementQuery;
                ElementQuery::from_root(window).match_predicate(|e| e.accessible_id().is_some_and(|a| a == "list-rooms")).find_first().and_then(|e| e.accessible_label()).map(|l| l.to_string()).unwrap_or_default()
            };
            check(window.get_rooms().row_count() > 0 || rooms == "Agent conversations, none yet", &format!("with no agent conversations their row shows no 0: {rooms:?}"));
            check(window.get_chats().iter().any(|r| r.session == "mike" && r.stamp.is_empty()),
                "an idle row without a message omits its activity timestamp");
            // Mike's turn started 65 s ago by the Host's clock.
            let started = chrono::Utc::now().timestamp_millis() - 65_000;
            let busy = serde_json::json!({"session": "mike", "set": {"busy": true, "latest_state": "thinking", "status_text": "Thinking", "turn_started_at": started}});
            check(control("/__control/agent", &busy).is_ok(), "Mike starts a turn");
            true
        })),
        ("turn timer", Box::new(move |_, window, _| {
            let Some(mike) = window.get_chats().iter().find(|r| r.session == "mike") else { return false };
            let stamp = mike.stamp.to_string();
            // "working 1m 05s": the row says it is a running time.
            let Some(time) = stamp.strip_prefix("working ").filter(|t| t.starts_with("1m ")) else { return false };
            if !mike.busy {
                return false;
            }
            let shape = time.len() == 6 && time.ends_with('s') && time[3..5].chars().all(|c| c.is_ascii_digit());
            check(shape, &format!("a working row shows its turn's running time where the last message's time was: {stamp}"));
            check(mike.activity == "Thinking", &format!("the status text stays as it is: {}", mike.activity));
            check_busy_preview(window, "mike", "Thinking");
            TURN_STAMP.with(|t| *t.borrow_mut() = stamp);
            shot(&out1, "sidebar-00-turn-timer");
            true
        })),
        ("turn ticks", Box::new(|_, window, elapsed| {
            let Some(mike) = window.get_chats().iter().find(|r| r.session == "mike") else { return false };
            let first = TURN_STAMP.with(|t| t.borrow().clone());
            if mike.stamp == first.as_str() && elapsed < Duration::from_secs(4) {
                return false;
            }
            check(mike.stamp != first.as_str(), &format!("the timer ticks by itself: {first} then {}", mike.stamp));
            let idle = serde_json::json!({"session": "mike", "set": {"busy": false, "latest_state": "idle",
                "status_text": "", "turn_started_at": 0, "last_message": "Done", "last_activity": chrono::Utc::now().timestamp_millis()}});
            check(control("/__control/agent", &idle).is_ok(), "Mike's turn ends");
            true
        })),
        ("turn over", Box::new(|app, window, _| {
            let Some(mike) = window.get_chats().iter().find(|r| r.session == "mike") else { return false };
            if mike.busy {
                return false;
            }
            let last = app.engine.borrow().roster().find("mike").map_or(0, |a| a.last_activity);
            let expected = crate::view::stamp(last);
            check(mike.stamp == expected.as_str(), &format!("idle again, the row shows the last message's time: {} (expected {expected})", mike.stamp));
            window.invoke_focus_search();
            true
        })),
        ("search", Box::new(|_, window, _| {
            if !window.get_search_focused() {
                return false;
            }
            headless::type_text("mik");
            true
        })),
        ("filtered", Box::new(|_, window, _| {
            if names(window) != ["Mike"] {
                return false;
            }
            check(crate::e2e::key_scope(window) == "search", "typing in the search filters the chats to Mike");
            for _ in 0..3 {
                headless::press(Key::Backspace);
            }
            true
        })),
        ("cleared", Box::new(|_, window, _| {
            if names(window).len() != 2 {
                return false;
            }
            let event = serde_json::json!({"type": "user-notification", "session": "mike", "persona": "Mike", "preview": "news"});
            check(control("/__control/event", &event).is_ok(), "Mike has news");
            true
        })),
        ("unread", Box::new(|_, window, _| {
            if !window.get_chats().iter().any(|r| r.session == "mike" && r.unread) {
                return false;
            }
            window.invoke_choose_scope("unread".into());
            true
        })),
        ("unread only", Box::new(|_, window, _| {
            if names(window) != ["Mike"] {
                return false;
            }
            check(true, "Unread shows only the chats with news");
            window.invoke_choose_scope("all".into());
            let helper = serde_json::json!({"session": "mike", "set": {"role": "helper", "parent_agent_id": "a1", "helper_state": "working"}});
            check(control("/__control/agent", &helper).is_ok(), "Mike becomes Rachel's sub-agent");
            true
        })),
        ("sub-agent folded", Box::new(|_, window, _| {
            let Some(rachel) = window.get_chats().iter().find(|r| r.session == "rachel") else { return false };
            if rachel.fold_count != 1 || names(window) != ["Rachel"] {
                return false;
            }
            check(rachel.folded, "a sub-agent starts folded under its chat (\"1 sub-agent\")");
            if let Some(app) = crate::app() {
                crate::commands::run(&app, window, "focus-sidebar");
            }
            window.set_sidebar_cursor("rachel".into());
            headless::press("l");
            true
        })),
        ("sub-agent unfolded", Box::new(|_, window, _| {
            if names(window).len() != 2 {
                return false;
            }
            check(true, "L on the chat unfolds its sub-agent");
            window.set_sidebar_cursor("mike".into());
            headless::press(Key::LeftArrow);
            true
        })),
        ("folded from the sub-agent", Box::new(|_, window, _| {
            if names(window) != ["Rachel"] {
                return false;
            }
            check(window.get_sidebar_cursor() == "rachel", "Left on a sub-agent folds its chat and moves the cursor up to it");
            headless::press(Key::RightArrow);
            true
        })),
        ("unfold with Right", Box::new(|_, window, _| {
            if !window.get_chats().iter().any(|row| row.session == "mike" && row.depth == 1) {
                return false;
            }
            check(true, "Right reveals the helper beneath its parent");
            let done = serde_json::json!({"session": "mike", "set": {"helper_state": "done"}});
            check(control("/__control/agent", &done).is_ok(), "Mike finishes");
            true
        })),
        ("folded", Box::new(move |_, window, _| {
            let Some(rachel) = window.get_chats().iter().find(|r| r.session == "rachel") else { return false };
            if rachel.done_count != 1 || names(window) != ["Rachel"] {
                return false;
            }
            check(!rachel.done_expanded, "a finished helper folds under its parent as \"1 helper done\"");
            shot(&out2, "sidebar-01-helpers");
            window.invoke_done_helpers_toggled(rachel.done_parent);
            true
        })),
        ("unfolded", Box::new(|_, window, _| {
            if names(window).len() != 2 {
                return false;
            }
            check(true, "the line unfolds the helper");
            let back = serde_json::json!({"session": "mike", "set": {"role": "agent", "parent_agent_id": "", "helper_state": "", "archived_at": 1790000000}});
            check(control("/__control/agent", &back).is_ok(), "Mike is archived");
            true
        })),
        ("archived", Box::new(|_, window, _| {
            if window.get_archived().row_count() != 1 || names(window) != ["Rachel"] {
                return false;
            }
            window.invoke_show_archive(true);
            let row = window.get_archived().row_data(0).expect("archived row");
            check(row.archived && row.name == "Mike", "an archived agent leaves the chats for the archive");
            window.invoke_restore_agent(row.session);
            true
        })),
        ("restored", Box::new(|_, window, _| {
            if window.get_archived().row_count() != 0 || names(window).len() != 2 {
                return false;
            }
            check(posts("/agent-archive").last().is_some_and(|r| r["body"]["archived"] == false), "Restore brings it back");
            window.invoke_show_archive(false);
            let runtime = serde_json::json!({"session": "rachel", "set": {"model": "", "effort": "", "status_text": "Reading the docs"}});
            check(control("/__control/agent", &runtime).is_ok(), "Rachel reports a status and no model");
            true
        })),
        ("header", Box::new(|_, window, _| {
            let pane = view();
            if pane.status != "Reading the docs" {
                return false;
            }
            check(pane.model.is_empty() && pane.effort.is_empty(), "the header then says the model is not reported and the effort is the default");
            if let Some(app) = crate::app() {
                // The folding check left the keyboard in the list. Its
                // width stays frozen until the composer takes focus.
                app.focus_composer();
                crate::commands::run(&app, window, "toggle-compact");
            }
            true
        })),
    ];
    compact::exercise(&mut stages, out3);
    let rest: Vec<Stage> = vec![
        ("compact work disclosure", Box::new(|_, window, _| {
            let marks = compact_marks();
            if marks.len() != 1 || marks[0].1 != "3" {
                return false;
            }
            let row = explorer_row("Rachel").unwrap_or_default();
            check(!spinners(true).iter().chain(&spinners(false)).any(|s| within(s, &row)),
                "one count covers the helper and both processes, without a spinner");
            if !window.get_chats().iter().any(|r| r.session == "rachel" && !r.folded) {
                check(native_ui_checks::click("fold-helpers:rachel"), "open the work disclosure");
            }
            true
        })),
        ("compact nested processes", Box::new(|_, window, _| {
            if native_ui_checks::element("sidebar-background-jobs:rachel").is_none() {
                return false;
            }
            check(native_ui_checks::click("sidebar-background-jobs:rachel"), "open the nested work list");
            let titles: Vec<String> = window.global::<crate::ProcessesBridge>().get_jobs().iter().map(|j| j.title.to_string()).collect();
            check(window.get_overlay() == "processes" && titles.iter().any(|t| t == "Watch the build"),
                &format!("nested background jobs open the work popover: {titles:?}"));
            headless::press(Key::Escape);
            true
        })),
        ("compact popover closed", Box::new(|_, window, _| {
            window.get_overlay().is_empty()
        })),
        ("compact marks on dark", Box::new(|app, window, _| {
            let theme = app.engine.borrow().reading_theme();
            THEME_BEFORE.with(|t| *t.borrow_mut() = theme);
            if window.global::<crate::Palette>().get_light() {
                app.engine.borrow_mut().set_reading_theme("night");
                crate::pump();
            }
            true
        })),
        transition::capture(&out5, "paper", "sidebar-02b-compact-work-light"),
        transition::capture(&out5, "night", "sidebar-02c-compact-work-dark"),
        ("work finishes", Box::new(|_, _, _| {
            check(compact_marks().len() == 1, "the unified count stays in the light and the dark theme");
            let done = serde_json::json!({"session": "mike", "set": {"helper_state": "done"}});
            let sent = control("/__control/agent", &done).and_then(|()| control("/__control/jobs", &serde_json::json!({"jobs": [],
                "event": {"type": "background-job-updated", "job": {"job_id": "w1", "agent_id": "a1", "status": "completed"}}})));
            check(sent.is_ok(), &format!("the helper and the processes finish: {sent:?}"));
            true
        })),
        ("compact marks gone", Box::new(|app, _, _| {
            if !compact_marks().is_empty() {
                return false;
            }
            check(true, "the marks go when the helper and the processes finish, though the finished helper stays listed under its open \"helpers done\" line");
            check(spinners(true).is_empty() && spinners(false).is_empty(), "and no spinner is left turning or standing once the processes finish");
            let back = serde_json::json!({"session": "mike", "set": {"role": "agent", "parent_agent_id": "", "helper_state": ""}});
            check(control("/__control/agent", &back).is_ok(), "Mike is a chat again");
            let theme = THEME_BEFORE.with(|t| t.borrow().clone());
            app.engine.borrow_mut().set_reading_theme(&theme);
            crate::pump();
            true
        })),
        ("compact rows back", Box::new(|_, window, _| {
            if names(window).len() != 2 {
                return false;
            }
            window.invoke_focus_search();
            true
        })),
        ("compact search", Box::new(move |_, window, elapsed| {
            if !window.get_search_focused() || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(true, "/ opens the search in the compact explorer");
            shot(&out4, "sidebar-03-compact-search");
            if let Some(app) = crate::app() {
                crate::commands::run(&app, window, "focus-sidebar");
                crate::commands::run(&app, window, "toggle-preview");
            }
            true
        })),
        ("preview on", Box::new(|app, window, _| {
            if !window.get_sidebar_focused() {
                return false;
            }
            let before = app.engine.borrow().selected_session().to_owned();
            // A recent message can move either chat to the top. Start on
            // the active chat and step toward its actual neighbour.
            let order = sessions(window);
            let Some(index) = order.iter().position(|id| id == &before) else { return false };
            window.set_sidebar_cursor(before.clone().into());
            headless::press(if index == 0 { "j" } else { "k" });
            PREVIEW_FROM.with(|p| *p.borrow_mut() = before);
            true
        })),
        ("previewed", Box::new(|app, window, elapsed| {
            let before = PREVIEW_FROM.with(|p| p.borrow().clone());
            if app.engine.borrow().selected_session() == before || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(window.get_sidebar_focused() && !report().composer_focused, "live preview opens the chat under the cursor and leaves the keyboard in the explorer");
            // Leaving the list can drop the queue reservation and wrap Rooms
            // onto two lines. Its previous center may now miss the list.
            let first = names(window).first().and_then(|name| explorer_row(name));
            eprintln!("preview held: width {}, first row {first:?}", window.get_explorer_compact_width());
            headless::pointer_exit();
            app.focus_composer();
            true
        })),
        ("pointer moves over the list", Box::new({
            let mut previous = None;
            move |app, window, _| {
                let order = sessions(window);
                if !report().composer_focused || window.get_sidebar_list_held() || app.list_frozen.get()
                    || window.get_search_focused() || order.len() != 2 || order[0] == order[1]
                {
                    previous = None;
                    return false;
                }
                let id = format!("sidebar-row:{}", order[0]);
                let Some(row) = native_ui_checks::element(&id).as_ref().map(rect) else {
                    previous = None;
                    return false;
                };
                let width = window.get_explorer_compact_width();
                let current = (order, row, width);
                if previous.as_ref() != Some(&current) {
                    previous = Some(current);
                    return false;
                }
                let (x, y) = (row.0 + row.2 / 2.0, row.1 + row.3 / 2.0);
                eprintln!("preview released: width {width}, {id} {row:?}, move once to ({x},{y})");
                FROZEN_ORDER.with(|o| *o.borrow_mut() = current.0);
                headless::pointer_move(x, y);
                true
            }
        })),
        ("pointer over the list", Box::new(|app, window, _| {
            if !window.get_sidebar_pointer_in_list() || window.get_sidebar_focused() {
                return false;
            }
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            check(app.list_frozen.get() && window.get_sidebar_list_held() && report().composer_focused
                && !window.get_search_focused() && sessions(window) == order, "the pointer alone holds the released list in order");
            news(app, &order, &order[1], "Fresh news while you look");
            true
        })),
        ("frozen", Box::new(move |app, window, elapsed| {
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            if !previewing(window, &order[1], "Fresh news while you look") || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(window.get_sidebar_pointer_in_list() && window.get_sidebar_list_held() && app.list_frozen.get()
                && !window.get_sidebar_focused() && report().composer_focused, "the pointer still holds the list after the preview updates");
            check(sessions(window) == order, &format!("while the pointer is over the list no row moves: {:?}, was {order:?}", sessions(window)));
            check(true, "and the lower row shows its new preview in place");
            shot(&out6, "sidebar-04-frozen-under-pointer");
            // Out of the list, over the chat.
            let (width, height, scale) = headless::size_from_env();
            headless::pointer_move(width as f32 / scale - 60.0, height as f32 / scale / 2.0);
            true
        })),
        ("caught up", Box::new(move |app, window, elapsed| {
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            if window.get_sidebar_pointer_in_list() || sessions(window).first() != Some(&order[1]) || elapsed < Duration::from_millis(200) {
                return false;
            }
            check(!app.list_frozen.get(), "the pointer leaving the list lets its order go");
            check(sessions(window) == [order[1].clone(), order[0].clone()], &format!("and the chat with news moves to the top in one update: {:?}", sessions(window)));
            shot(&out7, "sidebar-05-caught-up");
            // Now the keyboard alone: J/K in the list, the pointer over the chat.
            if let Some(app) = crate::app() {
                crate::commands::run(&app, window, "focus-sidebar");
            }
            true
        })),
        ("keyboard in the list", Box::new(|app, window, _| {
            if !window.get_sidebar_focused() || window.get_sidebar_pointer_in_list() {
                return false;
            }
            check(app.list_frozen.get(), "the keyboard in the list holds its order too");
            let order = sessions(window);
            window.set_sidebar_cursor(order[0].clone().into());
            FROZEN_ORDER.with(|o| *o.borrow_mut() = order.clone());
            news(app, &order, &order[1], "News while you step through");
            true
        })),
        ("frozen under the keyboard", Box::new(|_, window, elapsed| {
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            if !previewing(window, &order[1], "News while you step through") || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(sessions(window) == order, &format!("while the list has the keyboard no row moves: {:?}, was {order:?}", sessions(window)));
            headless::press("j");
            true
        })),
        ("j in the held list", Box::new(move |app, window, elapsed| {
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            if window.get_sidebar_cursor() != order[1].as_str() || elapsed < Duration::from_millis(200) {
                return false;
            }
            check(sessions(window) == order, "J steps to the next row as shown, and the list still holds");
            shot(&out8, "sidebar-06-frozen-under-keyboard");
            // The composer taking the keyboard counts as leaving the list.
            app.focus_composer();
            true
        })),
        ("caught up after the keyboard", Box::new(|app, window, elapsed| {
            let order = FROZEN_ORDER.with(|o| o.borrow().clone());
            if window.get_sidebar_focused() || sessions(window).first() != Some(&order[1]) || elapsed < Duration::from_millis(200) {
                return false;
            }
            check(!app.list_frozen.get(), "the composer taking the keyboard lets the order go");
            check(sessions(window) == [order[1].clone(), order[0].clone()], &format!("and the list catches up in one update: {:?}", sessions(window)));
            // Triage: Rachel works, Mike waits for an answer.
            let set = control("/__control/agent", &serde_json::json!({"session": "rachel", "set": {"latest_state": "thinking", "busy": true}}))
                .and_then(|()| control("/__control/agent", &serde_json::json!({"session": "mike", "set": {"latest_state": "waiting", "busy": false, "last_message": "Which region?"}})));
            check(set.is_ok(), &format!("Rachel works and Mike waits for an answer: {set:?}"));
            true
        })),
        ("triage counts", Box::new(|_, window, elapsed| {
            if window.get_triage_working() < 1 || window.get_triage_needs() < 1 {
                check(elapsed < Duration::from_secs(5), &format!("the chips count who works ({}) and who needs you ({})", window.get_triage_working(), window.get_triage_needs()));
                return elapsed >= Duration::from_secs(5);
            }
            run_command(window, "list-working");
            true
        })),
        ("working", Box::new(move |_, window, elapsed| {
            let shown = sessions(window);
            if window.get_scope() != "working" || shown.contains(&"mike".to_owned()) || elapsed < Duration::from_millis(300) {
                check(elapsed < Duration::from_secs(5), &format!("Working lists the working chats only: {shown:?}"));
                return elapsed >= Duration::from_secs(5);
            }
            check(shown.contains(&"rachel".to_owned()), &format!("Rachel, at work, is in Working: {shown:?}"));
            shot(&out9, "sidebar-07-working");
            run_command(window, "list-needs-you");
            true
        })),
        ("needs you", Box::new(move |_, window, elapsed| {
            let shown = sessions(window);
            if window.get_scope() != "needs-you" || !shown.contains(&"mike".to_owned()) || elapsed < Duration::from_millis(300) {
                check(elapsed < Duration::from_secs(5), &format!("Needs you lists Mike, who waits for an answer: {shown:?}"));
                return elapsed >= Duration::from_secs(5);
            }
            check(!shown.contains(&"rachel".to_owned()), &format!("and not Rachel, who works: {shown:?}"));
            shot(&out10, "sidebar-08-needs-you");
            // S on Mike's row in the explorer snoozes him until his next message.
            run_command(window, "focus-sidebar");
            window.set_sidebar_cursor("mike".into());
            true
        })),
        ("snooze key", Box::new(|_, window, elapsed| {
            if !window.get_sidebar_focused() || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::press("s");
            true
        })),
        ("snoozed", Box::new(move |app, window, elapsed| {
            let shown = sessions(window);
            if shown.contains(&"mike".to_owned()) || window.get_triage_snoozed() != 1 {
                check(elapsed < Duration::from_secs(5), &format!("S snoozes Mike: out of Needs you ({shown:?}), one snoozed ({})", window.get_triage_snoozed()));
                return elapsed >= Duration::from_secs(5);
            }
            check(app.engine.borrow().settings().get(crate::triage::SETTING).and_then(|v| v.get("mike")).is_some(), "the snooze is kept on this device");
            run_command(window, "list-snoozed");
            true
        })),
        ("snoozed list", Box::new(move |_, window, elapsed| {
            let mike = window.get_chats().iter().find(|r| r.session == "mike");
            if window.get_scope() != "snoozed" || mike.is_none() || elapsed < Duration::from_millis(300) {
                check(elapsed < Duration::from_secs(5), "Snoozed lists Mike");
                return elapsed >= Duration::from_secs(5);
            }
            check(mike.is_some_and(|r| r.snoozed == "next message"), "his row says until when: his next message");
            shot(&out11, "sidebar-09-snoozed");
            run_command(window, "list-needs-you");
            // Mike writes again: the snooze ends.
            let set = control("/__control/agent", &serde_json::json!({"session": "mike", "set": {"last_message": "Never mind, I picked one."}}));
            check(set.is_ok(), "Mike writes a new message");
            true
        })),
        ("woken", Box::new(|_, window, elapsed| {
            let shown = sessions(window);
            if !shown.contains(&"mike".to_owned()) || window.get_triage_snoozed() != 0 {
                check(elapsed < Duration::from_secs(5), &format!("his next message wakes Mike: back in Needs you ({shown:?})"));
                return elapsed >= Duration::from_secs(5);
            }
            check(true, "a new message ends a snooze until the next message");
            run_command(window, "list-all");
            true
        })),
    ];
    stages.extend(rest);
    compact::short_names(&mut stages, out.clone());
    compact::helper_rail(&mut stages, out.clone());
    compact::decision_indicator(&mut stages, out);
    run_stages(stages);
}
