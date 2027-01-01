//! The cards the user has open, as the janitor is shown them, and the words of the user it is to
//! hold them against. That the user spoke while a card was open is a reason to ask the janitor,
//! no more: whether the card still asks anything is for it to say.

use std::collections::HashSet;

use clarp_actor::Waiting;
use clarp_actor::conversation::Versioned;
use clarp_kernel::artifacts::ArtifactBook;
use clarp_kernel::artifacts::decisions::Decision;
use clarp_kernel::conversation::{Entry, Message};
use serde_json::{Value, json};

use super::super::janitor::shown;
use crate::janitors::reading;
use crate::wire::iso;

/// The ids of the decisions that are open, each with when it was asked.
pub(in super::super) fn open_in(book: &ArtifactBook, now: i64) -> Vec<(String, i64)> {
    book.artifacts()
        .filter(|item| item.deleted_at.is_none())
        .filter_map(|item| Some((item.created_at, item.decision.as_ref()?)))
        .filter(|(_, d)| d.open(now))
        .map(|(made, d)| (d.decision_id.clone(), made))
        .collect()
}

/// What the user said, each with when it was sent: a message that had to wait has its row from
/// when it was read.
pub(super) fn words(rows: &[Versioned]) -> Vec<(String, i64)> {
    rows.iter()
        .filter(|row| reading::said(row).is_some_and(|one| one.by_user))
        .map(|row| {
            let sent = match &row.entry {
                Entry::Message(message) => message.sent_at_ms,
                _ => None,
            };
            (row.entry.id().to_owned(), sent.unwrap_or(row.ts_ms))
        })
        .collect()
}

/// The words no run has held against the cards, said while one of the open ones was there.
pub(super) fn unjudged(
    words: &[(String, i64)],
    open: &[(String, i64)],
    judged: &HashSet<String>,
    started_ms: i64,
) -> Vec<String> {
    let Some(first) = open.iter().map(|(_, made)| *made).min() else {
        return Vec::new();
    };
    words
        .iter()
        .filter(|(id, sent)| *sent >= first.max(started_ms) && !judged.contains(id))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Puts the user's messages that still wait for the agent among the rows, where they were sent.
pub(super) fn with_waiting(rows: &mut Vec<Versioned>, waiting: &[Waiting]) {
    for one in waiting.iter().filter(|one| one.origin.is_user_send()) {
        if rows.iter().any(|row| row.entry.id() == one.message_id) {
            continue;
        }
        let sent = one.accepted_at_ms;
        let before = rows.iter().rposition(|row| row.ts_ms <= sent);
        let message = Message {
            id: one.message_id.clone(),
            text: one.text.clone(),
            origin: one.origin.clone(),
            ..Default::default()
        };
        let row = Versioned::of(Entry::Message(message), 0, sent);
        rows.insert(before.map_or(0, |at| at + 1), row);
    }
}

fn offered(d: &Decision) -> Vec<&str> {
    if d.response_type == "approval" {
        return vec![&d.yes_label, &d.no_label];
    }
    let labels = d.options.iter().map(|option| option["label"].as_str());
    labels.map(Option::unwrap_or_default).collect()
}

/// The cards the user has open, and those that ended while what is shown was said.
pub(super) fn cards(
    book: &ArtifactBook,
    begins_ms: i64,
    now: i64,
    words: &[(String, i64)],
) -> Vec<Value> {
    reading::cards(book, begins_ms, now)
        .filter_map(|(item, status)| {
            let d = item.decision.as_ref()?;
            let mut card = json!({"title": item.title, "question": d.question, "status": status});
            if let Some(form) = item.form_asked() {
                card["form_id"] = json!(form);
            }
            if !d.open(now) {
                return Some(card);
            }
            let since = words.iter().filter(|(_, sent)| *sent >= item.created_at);
            card["decision_id"] = json!(d.decision_id);
            card["response_type"] = json!(d.response_type);
            card["options"] = json!(offered(d));
            card["created_at"] = json!(iso(item.created_at));
            card["user_said_since"] = since.map(|(id, _)| json!(id)).collect();
            // A connector's card holds the arguments of its call there.
            if !item.payload.contains_key("oauth_connector") {
                card["context"] = json!(shown(&d.context, 1200));
            }
            if let Some(until) = d.active_snooze(now) {
                card["snoozed_until"] = json!(iso(until));
            }
            Some(card)
        })
        .collect()
}
