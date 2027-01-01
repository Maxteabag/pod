//! The rows of a chat with a teammate.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat};
use clarp_core::chat_key::UserId;
use clarp_core::org_client::{AgentSeat, Call, DirectChat, SeatHistory};
use clarp_core::people::{Talk, agents_name};
use clarp_core::presentation::PresentedRow;
use clarp_core::protocol::Message;
use clarp_core::tr;

use super::calls::call_line;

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
    /// Who else reads the chat, and since when. None before one of the two
    /// said something.
    pub chat: Option<&'a DirectChat>,
    /// Who looks at it.
    pub me: &'a UserId,
    /// The calls of the two.
    pub calls: &'a [Call],
}

/// The row of a call. The card of its transcript stands there too.
pub fn call_row(call: &Call) -> String {
    format!("call-{}", call.created_ms)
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
    let mut lines = beside.chat.filter(|_| !rows.is_empty()).map(|chat| lines(&rows, beside.name, chat)).unwrap_or_default();
    lines.extend(calls(&rows, beside));
    // Where one belongs can be above what is read here.
    lines.retain(|(at, _)| *at > 0 || !conversation.has_more());
    lines.sort_by(|(a, one), (b, other)| a.cmp(b).then_with(|| one.timestamp.cmp(&other.timestamp)));
    for (at, line) in lines.into_iter().rev() {
        rows.insert(at, present(at, line));
    }
    rows
}

/// What is said between the messages, each with the row it stands before.
fn lines(rows: &[Arc<PresentedRow>], name: &str, chat: &DirectChat) -> Vec<(usize, Message)> {
    let since = |time: &str| rows.iter().position(|row| row.message.timestamp.as_str() >= time).unwrap_or(rows.len());
    let device = chat.new_device_ms.map(iso).map(|time| (since(&time), line(format!("new-device-{time}"), new_device(name), time)));
    let agents = chat.agents().map(|seat| {
        let time = iso(seat.since_ms);
        let at = match seat.history {
            SeatHistory::All => since(&time),
            // Between what it can't read and what it can.
            SeatHistory::New => rows.iter().rposition(|row| row.message.revision > 0 && row.message.revision <= seat.unread).map_or(0, |at| at + 1),
        };
        // It may have asked long before it was let in.
        let after = at.checked_sub(1).map(|before| &rows[before].message.timestamp);
        let time = after.filter(|after| **after > time).cloned().unwrap_or(time);
        let time = rows.get(at).map(|row| &row.message.timestamp).filter(|next| **next < time).cloned().unwrap_or(time);
        (at, line(format!("agent-{}", seat.id), joined(seat), time))
    });
    device.into_iter().chain(agents).collect()
}

/// A call stands where it was made.
fn calls(rows: &[Arc<PresentedRow>], beside: &Beside<'_>) -> Vec<(usize, Message)> {
    let of = |call: &Call| {
        let (said, time) = (call_line(call, beside.me)?, iso(call.created_ms));
        let at = rows.iter().position(|row| row.message.timestamp.as_str() >= time.as_str()).unwrap_or(rows.len());
        let text = said.transcript.map_or(said.text.clone(), |transcript| format!("{}\n{transcript}", said.text));
        Some((at, line(call_row(call), text, time)))
    };
    beside.calls.iter().filter_map(of).collect()
}

/// Said where an agent began to read.
fn joined(seat: &AgentSeat) -> String {
    let name = agents_name(&seat.owner_name, &seat.agent);
    match seat.history {
        // i18n: a line in the chat with a teammate, where somebody brought an agent in; {} is “alice’s agent “Name””
        SeatHistory::New => tr!("{} joined and reads new messages only.", name),
        // i18n: a line in the chat with a teammate, where somebody brought an agent in; {} is “alice’s agent “Name””
        SeatHistory::All => tr!("{} joined and reads everything in this chat.", name),
    }
}

/// Said where somebody signed in as the teammate and none of their devices
/// confirmed it.
pub(super) fn new_device(name: &str) -> String {
    // i18n: a line in the chat with a teammate, where they began to write from another device; {} is the person's name
    tr!("{} is using a new device that no earlier device confirmed.", name)
}

fn line(id: String, text: String, timestamp: String) -> Message {
    Message {
        id,
        role: "system".into(),
        kind: WRITTEN.into(),
        display_text: text.clone(),
        text,
        timestamp,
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
