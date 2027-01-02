//! The composer that commands write in: the active pane's, or that of the chat
//! beside the artifact panel while the reader is in the panel, which has none.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Act;
use slint::SharedString;

use crate::{App, AppWindow, people_view};

/// The pane written in.
pub(super) fn pane(app: &App) -> SharedString {
    let beside = app.engine.borrow().panes().chat_beside_artifact();
    beside.map_or_else(|| app.active_id(), SharedString::from)
}

/// The chat written to; None when the pane shows none.
pub(super) fn chat(app: &App) -> Option<ChatKey> {
    app.chat_of(&pane(app))
}

/// What is written there.
pub(super) fn text(app: &App) -> String {
    let pane = pane(app);
    app.pane_drafts().into_iter().find(|(id, ..)| *id == pane.as_str()).map(|(.., text)| text).unwrap_or_default()
}

/// The text as the Host is told of it: nothing of what is written to a
/// teammate.
pub(super) fn told(app: &App) -> String {
    if chat(app).is_some_and(|chat| chat.is_teammate()) { String::new() } else { text(app) }
}

pub(super) fn write(app: &App, text: &str) {
    app.set_draft_at(&pane(app), text, text.len());
}

/// Sends `text`, or what is written when it is None.
pub(super) fn send(app: &App, w: &AppWindow, text: Option<&str>) -> Result<(), String> {
    let words = text.map_or_else(|| self::text(app), str::to_owned);
    if words.trim().is_empty() {
        return Err("empty draft".into());
    }
    // An agent may write a draft. What it sends to a teammate says who wrote
    // it, and only goes where the person lets it.
    if chat(app).is_some_and(|chat| !people_view::may_reach(app, &chat, Act::Write)) {
        return Err("only the person at this computer can send to a teammate".into());
    }
    w.invoke_send(pane(app), words.into(), false);
    if !self::text(app).is_empty() {
        return Err("draft not sent".into());
    }
    Ok(())
}
