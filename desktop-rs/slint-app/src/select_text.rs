//! Selecting text in the chat. Slint's rich text cannot be selected, so the
//! loaded chat opens as plain text on the select-text page, where the mouse
//! or Shift+arrows select and Ctrl+C copies. Selecting from a message opens
//! the transcript at that message. From `V` in the chat the caret starts
//! at the latest.

use clarp_core::chat_key::ChatKey;
use clarp_core::protocol::Message;
use slint::ComponentHandle;

use crate::{App, AppWindow, DialogsBridge, people_view};

/// A message as it reads: what its copy button copies.
fn readable(m: &Message) -> String {
    match clarp_core::decision_receipt::parse(&m.text) {
        // A receipt reads as its question and outcome, not the Host's prompt.
        Some(receipt) => format!("{}\n{}", receipt.question, receipt.outcome.label()),
        // A reply copies its written form only.
        None if m.display_text.is_empty() && m.role == "user" => m.text.clone(),
        // Its spoken part is a summary beside the reply, never its text
        // (#823); a reply that is only spoken copies its spoken words.
        None if m.role == "assistant" && clarp_core::text::carries_speech(&m.text) => {
            clarp_core::text::reply_parts(&m.text, m.kind == "live").1
        }
        None => m.display_text.clone(),
    }
}

/// The text of message `id` in pane `pane`'s chat. What people write each
/// other is copied as it was written: nothing in it is a receipt or speech.
pub fn message_text(app: &App, pane: &str, id: &str) -> Option<String> {
    if let Some(chat) = people_view::with(app, pane) {
        let people = app.people.borrow();
        return people.conversation(&chat)?.rows().iter().find(|m| m.id == id).map(|m| m.text.clone());
    }
    let session = app.session_of(pane);
    app.engine.borrow().conversation(&session).and_then(|c| c.rows().iter().find(|m| m.id == id).map(readable))
}

fn open(app: &App, window: &AppWindow, title: String, body: String, selected: (usize, usize)) {
    let dialogs = window.global::<DialogsBridge>();
    dialogs.set_select_title(title.into());
    dialogs.set_select_body(body.into());
    dialogs.set_select_from(selected.0 as i32);
    dialogs.set_select_to(selected.1 as i32);
    crate::commands::open_overlay(app, window, "select-text");
    window.invoke_open_select_text();
}

/// The chat of `chat` as it reads, and what the page calls it.
fn chat_body(app: &App, chat: &ChatKey) -> (String, Body) {
    match chat {
        ChatKey::Agent(session) => {
            let engine = app.engine.borrow();
            let name = engine.chat_name(session);
            let body = engine.conversation(session).map(|c| body(c.rows(), &name, readable)).unwrap_or_default();
            (name, body)
        }
        ChatKey::Teammate { .. } => {
            let people = app.people.borrow();
            let name = people.person(chat).map(|person| person.name.to_owned()).unwrap_or_default();
            let body = people.conversation(chat).map(|c| body(c.rows(), &name, |m| m.text.clone())).unwrap_or_default();
            (name, body)
        }
    }
}

/// A text, and where in it each message is (UTF-8 byte offsets).
type Body = (String, Vec<(String, usize, usize)>);

/// The messages, oldest first, each one under who wrote it: `name`, unless it
/// says otherwise.
fn body(rows: &[Message], name: &str, readable: impl Fn(&Message) -> String) -> Body {
    let mut body = String::new();
    let mut spans = Vec::new();
    for m in rows.iter().filter(|m| !m.activity && !m.pending && m.kind != "live" && (m.role == "user" || m.role == "assistant")) {
        let text = readable(m);
        if text.trim().is_empty() {
            continue;
        }
        // i18n: select-text page, before each of the user's own messages (pronoun, a colon follows)
        let who = if m.role == "user" { clarp_core::tr!("select text" => "You") } else if !m.sender_name.is_empty() { m.sender_name.clone() } else { name.to_owned() };
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&who);
        body.push_str(":\n");
        spans.push((m.id.clone(), body.len(), body.len() + text.len()));
        body.push_str(&text);
    }
    (body, spans)
}

/// The whole loaded chat on the select-text page: message `id` selected and
/// in view when it is in it, else the caret at the end.
fn open_chat(app: &App, window: &AppWindow, chat: Option<ChatKey>, id: Option<&str>) {
    let Some(chat) = chat else { return };
    let (name, (body, spans)) = chat_body(app, &chat);
    if body.is_empty() {
        // i18n: error banner: the chat has no messages to select text from
        app.engine.borrow_mut().report_error(&clarp_core::tr!("Nothing in this chat to select from yet"));
        return;
    }
    let selected = id.and_then(|id| spans.iter().find(|(m, ..)| m == id)).map_or((body.len(), body.len()), |(_, from, to)| (*from, *to));
    // i18n: select-text page title; {} is the chat's name
    open(app, window, clarp_core::tr!("Select text: {}", name), body, selected);
}

/// The chat with one message selected after using its selection action: the selection starts there and reaches any other message.
pub fn open_message(app: &App, window: &AppWindow, pane: &str, id: &str) {
    open_chat(app, window, app.chat_of(pane), Some(id));
}

/// The chat in the active pane, the caret at its latest message.
pub fn open_conversation(app: &App, window: &AppWindow) {
    open_chat(app, window, app.active_chat(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, role: &str, text: &str, sender: &str) -> Message {
        Message { id: id.into(), role: role.into(), text: text.into(), sender_name: sender.into(), ..Message::default() }
    }

    #[test]
    fn every_message_stands_under_who_wrote_it() {
        clarp_core::i18n::set_current("en");
        let rows = [
            message("m1", "assistant", "Shall we ship on Friday?", ""),
            message("m2", "user", "Yes", ""),
            message("m3", "assistant", "The test is green", "alice’s agent “agent-alice”"),
        ];
        let (text, spans) = body(&rows, "bob", |m| m.text.clone());
        assert_eq!(text, "bob:\nShall we ship on Friday?\n\nYou:\nYes\n\nalice’s agent “agent-alice”:\nThe test is green");
        let found: Vec<_> = spans.iter().map(|(id, from, to)| (id.as_str(), &text[*from..*to])).collect();
        assert_eq!(found, [("m1", "Shall we ship on Friday?"), ("m2", "Yes"), ("m3", "The test is green")]);
    }
}
