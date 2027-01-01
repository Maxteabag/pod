//! Teammates' chats among the agents'.

use std::cmp::Reverse;

use clarp_core::chat_preview;
use clarp_core::json::Object;
use clarp_core::text::plain_preview_text;
use clarp_core::tr;
use clarp_engine::people::{Called, OnTheLine, PersonRow};
use serde_json::json;

use super::calls::{CallLine, call_line};

// i18n-screen: chat list

/// Where a chat belongs in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub pinned: bool,
    pub snoozed: bool,
    /// When something last happened in it.
    pub at_ms: i64,
}

impl Place {
    /// Chats that are put off are last, and the pinned ones first among each.
    fn group(self) -> (bool, bool) {
        (self.snoozed, !self.pinned)
    }
}

/// One list of the agents' chats, in the order they have among themselves,
/// and the teammates'. An agent's chat stands above newer ones once it was
/// written to, so it counts as being as new as anything below it.
pub fn merge<T>(agents: Vec<(Place, T)>, mut people: Vec<(Place, T)>) -> Vec<T> {
    people.sort_by_key(|(place, _)| (place.group(), Reverse(place.at_ms)));
    let mut keys = Vec::with_capacity(agents.len());
    for (place, _) in agents.iter().rev() {
        let below = keys.last().filter(|(group, _)| *group == place.group()).map_or(i64::MIN, |(_, Reverse(at))| *at);
        keys.push((place.group(), Reverse(place.at_ms.max(below))));
    }
    let mut merged = Vec::with_capacity(agents.len() + people.len());
    let mut people = people.into_iter().peekable();
    for ((_, agent), key) in agents.into_iter().zip(keys.into_iter().rev()) {
        while let Some((_, person)) = people.next_if(|(place, _)| (place.group(), Reverse(place.at_ms)) < key) {
            merged.push(person);
        }
        merged.push(agent);
    }
    merged.extend(people.map(|(_, person)| person));
    merged
}

fn needs_you(row: &PersonRow) -> bool {
    row.unread > 0 || row.failed
}

/// Whether a teammate's chat is shown in one of the list's scopes.
pub fn in_scope(scope: &str, row: &PersonRow, snoozed: bool) -> bool {
    match scope {
        "unread" => row.unread > 0 && !snoozed,
        // What agents are doing.
        "watch" | "working" => false,
        "needs-you" => needs_you(row) && !snoozed,
        "done" => !needs_you(row) && !snoozed,
        "snoozed" => snoozed,
        _ => true,
    }
}

pub fn matches(query: &str, row: &PersonRow) -> bool {
    let needle = query.trim().to_lowercase();
    [&row.name, &row.organization, &row.preview].iter().any(|field| field.to_lowercase().contains(&needle))
}

/// Chats, not messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub unread: i32,
    pub needs_you: i32,
    pub snoozed: i32,
}

/// `rows` says of each whether it is put off.
pub fn counts<'a>(rows: impl IntoIterator<Item = (&'a PersonRow, bool)>) -> Count {
    rows.into_iter().fold(Count::default(), |count, (row, snoozed)| Count {
        unread: count.unread + i32::from(in_scope("unread", row, snoozed)),
        needs_you: count.needs_you + i32::from(in_scope("needs-you", row, snoozed)),
        snoozed: count.snoozed + i32::from(snoozed),
    })
}

/// What a teammate's row says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub preview: String,
    /// In the colour of a warning, before the rest.
    pub warning: String,
    /// The row's name for a screen reader.
    pub label: String,
}

pub fn line(row: &PersonRow) -> Line {
    // Its signs are for the chat, where they are drawn.
    let words = plain_preview_text(&row.preview).split_whitespace().collect::<Vec<_>>().join(" ");
    // Nothing was said since.
    let called = row.called.as_ref().and_then(|Called { call, mine }| call_line(call, if *mine { &call.caller } else { &call.callee }));
    let preview = match &row.agent {
        // i18n: chat list, a teammate's row, in place of the last message while that person calls you
        _ if row.now == OnTheLine::Rings => tr!("Calling you…"),
        // i18n: chat list, a teammate's row, in place of the last message while you talk with that person
        _ if matches!(row.now, OnTheLine::Talks | OnTheLine::IsTranscribed) => tr!("In a call with you"),
        // i18n: chat list, a teammate's row, in place of the last message while that person is called and has not answered yet
        _ if row.now == OnTheLine::IsCalled => tr!("Ringing…"),
        _ if called.is_some() => called.map(|CallLine { text, .. }| text).unwrap_or_default(),
        _ if words.is_empty() => words,
        // i18n: chat list preview of what somebody else's agent said in a chat; {0} is the agent, {1} what it said
        Some(agent) => tr!("{0}: {1}", agent, words),
        None if row.own => chat_preview::line(&own(&words)).unwrap_or(words),
        None => words,
    };
    Line {
        preview,
        warning: match row.now {
            // i18n: chat list, a teammate's row, while the call with that person is turned into text. The same word as in the call
            OnTheLine::IsTranscribed => tr!("Transcribing"),
            // i18n: chat list, a teammate's row: the person's last message was refused and waits for them to decide
            _ if row.failed => tr!("Message not sent"),
            _ => String::new(),
        },
        // i18n: chat list, a teammate's row for a screen reader; {0} is the person's name, {1} the organization's
        label: tr!("{0}, teammate, {1}", row.name, row.organization),
    }
}

fn own(words: &str) -> Object {
    json!({"kind": "text", "text": words, "own": true}).as_object().cloned().unwrap_or_default()
}
