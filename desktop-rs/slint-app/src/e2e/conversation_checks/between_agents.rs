//! The newest seven hundred rows of a chat are between agents. Conversation
//! view opens with what was said with the user, a turn's work is read when it
//! opens, and a message between agents is still found.

use clarp_core::chat_view;
use serde_json::{Value, json};

use super::{Stage, app_now, check, control, has, ids, press, requests, shot};
use crate::search_view::{self, JumpState};

const CHAT: &str = "mike";

fn history() -> Value {
    let mut rows = vec![
        json!({"id": "far-u", "role": "user", "text": "Is the build green?", "origin": "user", "trace_id": "far", "view": "conversation", "timestamp": "2026-11-20T10:00:00Z"}),
        json!({"id": "far-w", "role": "assistant", "text": "Reading the build log.", "phase": "commentary", "trace_id": "far", "view": "session", "timestamp": "2026-11-20T10:00:05Z"}),
        json!({"id": "far-f", "role": "assistant", "text": "It is green.", "phase": "final", "trace_id": "far", "view": "conversation", "session_rows": 1, "timestamp": "2026-11-20T10:00:10Z"}),
    ];
    rows.extend((0..700).map(|n| {
        let (role, text) = if n % 2 == 0 { ("user", "Has the deploy ended?") } else { ("assistant", "Not yet.") };
        json!({"id": format!("far-a-{n}"), "role": role, "text": text, "origin": "agent", "sender_name": "Bella", "audience": "agents",
            "trace_id": format!("far-t-{}", n / 2), "view": "session", "timestamp": format!("2026-11-21T{:02}:{:02}:00Z", n / 60, n % 60)})
    }));
    Value::Array(rows)
}

/// The reads of older pages: the view that each asked for, "" for whole rows.
fn older_pages() -> Vec<String> {
    requests("GET", "/log")
        .iter()
        .map(|read| &read["query"])
        .filter(|query| query["session"] == CHAT && query.get("before").is_some())
        .map(|query| query["view"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn between_agents() -> usize {
    ids().iter().filter(|id| id.starts_with("far-a-")).count()
}

pub(super) fn stages(out: String) -> Vec<Stage> {
    vec![
        ("agents fill a chat", Box::new(|app, _, _| {
            check(control("/__control/chat-view", &json!({"refuse": false})).is_ok(), "the Host takes a chat's view again");
            check(control("/__control/turns", &json!({"session": CHAT, "turns": history()})).is_ok(), "the newest 700 rows of a chat are between agents");
            app.engine.borrow_mut().set_chat_view(CHAT, chat_view::CONVERSATION);
            search_view::open_message(&app_now(), CHAT, "");
            true
        })),
        ("its conversation opens", Box::new(move |_, _, _| {
            if !has("far-u") || !has("far-f") {
                return false;
            }
            check(between_agents() == 0 && !has("far-w"), &format!("it opens with what was said with the user: {:?}", ids()));
            check(older_pages() == [chat_view::CONVERSATION], &format!("one page of the conversation was enough: {:?}", older_pages()));
            shot(&out, "conversation-11-past-agents");
            check(press("work:far-f"), "Show work on the reply");
            true
        })),
        ("a turn's work is read when it opens", Box::new(|_, _, _| {
            if !has("far-w") {
                return false;
            }
            check(ids() == ["far-u", "far-f", "far-w"], &format!("under its reply: {:?}", ids()));
            search_view::open_message(&app_now(), CHAT, "far-a-300");
            true
        })),
        ("a message between agents is looked for", Box::new(|app, _, _| {
            if search_view::jump_state() != JumpState::Failed || !has("far-u") {
                return false;
            }
            let found = app.engine.borrow().conversation(CHAT).is_some_and(|chat| chat.index_of("far-a-300").is_some());
            check(found && between_agents() == 0, "it was read, and this view does not draw it, so the conversation is back");
            let pages = older_pages();
            check(pages.iter().filter(|view| view.is_empty()).count() >= 2, &format!("the chat was read whole for it: {pages:?}"));
            app.engine.borrow_mut().set_chat_view(CHAT, chat_view::SESSION);
            true
        })),
        ("Session reads the chat whole", Box::new(|_, _, _| {
            if !has("far-a-699") {
                return false;
            }
            check(!has("far-u") && between_agents() == 100, &format!("its newest page, without a gap: {}", ids().len()));
            true
        })),
    ]
}
