//! Open real card and drawer buttons against paged fake Host history.
use super::{app_now, check, control, in_view, run_stages, shot};
use crate::IntentionsBridge;
use crate::e2e::{native_ui_checks::click, requests};
use serde_json::json;
use slint::ComponentHandle;
use std::time::Duration;

fn arrived(app: &crate::App, window: &crate::AppWindow, id: &str) -> bool {
    window.get_surface() == "chats"
        && app.active_session() == "mike"
        && app.marked_row() == id
        && in_view(id)
        && !app.active_report().at_end
        && !app.active_report().follows
}

pub(crate) fn run(out: String) {
    run_stages(vec![
        ("seed answer outside the tail", Box::new(|app, window, _| {
            if !app.engine.borrow().conversation("rachel").is_some_and(|c| !c.loading() && !c.is_empty()) {
                return false;
            }
            check(control("/__control/fill", &json!({
                "session":"mike", "count":700, "prefix":"Report entry"
            })).is_ok(), "loaded 700 turns");
            check(control("/__control/intentions", &json!({"items":[
                {"id":"qa", "title":"Which report?", "owner_session":"mike", "kind":"question",
                 "status":"verified_done", "answer":"Report entry 31", "answer_message_id":"mike-31",
                 "prompt_entries":[{"text":"Which report?", "message_id":"mike-30"}]},
                {"id":"task", "title":"Check reports", "owner_session":"mike", "status":"active",
                 "prompt_entries":[{"text":"Start", "message_id":"mike-20"},
                                   {"text":"Continue", "message_id":"mike-480"}, {"text":"Unlinked"}]}
            ]})).is_ok(), "loaded two intentions for the same owner");
            check(crate::commands::run(&app_now(), window, "intentions"), "opened Intentions");
            let bridge = window.global::<IntentionsBridge>();
            bridge.invoke_choose_kind("question".into());
            bridge.invoke_set_filter("all".into());
            true
        })),
        ("select question", Box::new(|app, window, _| {
            if window.get_surface() != "intentions" || app.engine.borrow().intentions().is_empty() {
                return false;
            }
            window.global::<IntentionsBridge>().invoke_select("qa".into());
            true
        })),
        ("click Open chat", Box::new(|_, window, _| {
            window.global::<IntentionsBridge>().get_sel_answer() == "Report entry 31"
                && click("intention-detail-chat")
        })),
        ("answer marked inside the viewport", Box::new(move |app, window, _| {
            if !arrived(app, window, "mike-31") {
                return false;
            }
            let pages = requests("GET", "/log");
            let cursors: std::collections::HashSet<_> = pages.iter()
                .filter(|r| r["query"]["session"] == "mike")
                .filter_map(|r| r["query"]["before"].as_str()).collect();
            check(cursors.len() >= 2, &format!("paged back to the answer through {cursors:?}"));
            check(!in_view("mike-699"), "Open chat highlighted the answer above the tail");
            shot(&out, "intention-chat-answer");
            true
        })),
        ("answer stays after the mark expires", Box::new(|app, window, elapsed| {
            let report = app.active_report();
            if report.at_end || report.follows || !in_view("mike-31") {
                check(false, &format!("the answer moved out of view: {report:?}"));
            }
            if elapsed < Duration::from_secs(4) || !app.marked_row().is_empty() {
                return false;
            }
            check(in_view("mike-31"), "the answer stayed in view after expiry");
            crate::commands::run(&app_now(), window, "intentions");
            window.global::<IntentionsBridge>().invoke_choose_kind("task".into());
            true
        })),
        ("open task", Box::new(|_, window, _| {
            let bridge = window.global::<IntentionsBridge>();
            if bridge.get_sel_id() != "task" {
                bridge.invoke_select("task".into());
                return false;
            }
            click("intention-detail-chat")
        })),
        ("latest linked prompt", Box::new(|app, window, _| {
            if !arrived(app, window, "mike-480") {
                return false;
            }
            check(true, "task card revealed the latest linked prompt in the already open chat");
            crate::commands::run(&app_now(), window, "intentions");
            window.global::<IntentionsBridge>().invoke_choose_kind("question".into());
            true
        })),
        ("open question", Box::new(|_, window, _| {
            let bridge = window.global::<IntentionsBridge>();
            if bridge.get_sel_id() != "qa" {
                bridge.invoke_select("qa".into());
                return false;
            }
            click("intention-detail-chat")
        })),
        ("card answer", Box::new(|app, window, _| {
            if !arrived(app, window, "mike-31") {
                return false;
            }
            check(true, "question card also highlighted the exact answer");
            true
        })),
    ]);
}
