//! The rows of a chat with a teammate.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat};
use clarp_core::people::Talk;
use clarp_core::presentation::PresentedRow;
use clarp_core::protocol::Message;
use clarp_core::tr;

// i18n-screen: a teammate's chat

/// The kind of every message here. An agent's reply can hold a part that is
/// spoken, and a Host's prompt can stand for a decision. A person who writes
/// the same means the words, so nothing is read into them.
pub const WRITTEN: &str = "written";

/// What the rows say besides the messages.
#[derive(Debug, Clone, Copy)]
pub struct Beside<'a> {
    /// The teammate's name.
    pub name: &'a str,
    /// Since when they use a device that none of their others confirmed.
    pub new_device_ms: Option<i64>,
}

/// `title` names an artifact of the organization, if its name is known.
pub fn rows<'a>(talk: &Talk, beside: &Beside<'_>, title: impl Fn(&str) -> Option<&'a str>) -> Vec<Arc<PresentedRow>> {
    let conversation = talk.conversation();
    let mut files: HashMap<&str, Vec<&str>> = HashMap::new();
    for (row, file) in talk.artifacts() {
        files.entry(row).or_default().push(file);
    }
    // A message always has words. One that is only a file has the file's
    // name, which its card says as well.
    let only_names_files = |message: &Message| {
        let names = files.get(message.id.as_str()).and_then(|files| files.iter().map(|file| title(file)).collect::<Option<Vec<_>>>());
        names.is_some_and(|names| names.join(", ") == message.text)
    };
    let mut rows: Vec<Arc<PresentedRow>> = conversation
        .rows()
        .iter()
        .enumerate()
        .map(|(at, message)| {
            let mut message = Message { kind: WRITTEN.into(), ..message.clone() };
            if only_names_files(&message) {
                message.text.clear();
                message.display_text.clear();
            }
            present(at, message)
        })
        .collect();
    if let Some(since) = beside.new_device_ms.map(iso) {
        let at = rows.iter().position(|row| row.message.timestamp >= since).unwrap_or(rows.len());
        // Where it belongs is above what is read here.
        if !rows.is_empty() && (at > 0 || !conversation.has_more()) {
            rows.insert(at, present(at, new_device_line(beside.name, since)));
        }
    }
    rows
}

/// Said where somebody signed in as the teammate and none of their devices
/// confirmed it.
pub(super) fn new_device(name: &str) -> String {
    // i18n: a line in the chat with a teammate, where they began to write from another device; {} is the person's name
    tr!("{} is using a new device that no earlier device confirmed.", name)
}

fn new_device_line(name: &str, since: String) -> Message {
    let text = new_device(name);
    Message {
        id: format!("new-device-{since}"),
        role: "system".into(),
        kind: WRITTEN.into(),
        display_text: text.clone(),
        text,
        timestamp: since,
        ..Message::default()
    }
}

/// Written as the messages' own times are, so that they compare as text.
fn iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn present(source_row: usize, message: Message) -> Arc<PresentedRow> {
    Arc::new(PresentedRow {
        source_row,
        body: message.text.clone(),
        message,
        activity: false,
        tools: Vec::new(),
        display_cells: Vec::new(),
        activity_count: 0,
        group_ids: Vec::new(),
        group_label: String::new(),
        group_expanded: false,
        activity_inline: false,
        activity_label: String::new(),
        explanation_repeat: 0,
    })
}
