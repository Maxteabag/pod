//! The rows of a chat with a teammate.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat};
use clarp_core::chat_key::UserId;
use clarp_core::org_client::{AgentSeat, Call, CopiedTo, CopyGiven, DirectChat, SeatHistory, SeatLeft};
use clarp_core::people::{Talk, agents_name};
use clarp_core::presentation::PresentedRow;
use clarp_core::protocol::Message;
use clarp_core::tr;

use crate::org_governance::readable_slug;

use super::calls::{asked_for_call, call_line};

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
    /// Who looks at it, and what they are called there.
    pub me: &'a UserId,
    pub my_name: &'a str,
    pub organization: &'a str,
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
    let mut lines = beside.chat.filter(|_| !rows.is_empty()).map(|chat| lines(&rows, beside, chat)).unwrap_or_default();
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
fn lines(rows: &[Arc<PresentedRow>], beside: &Beside<'_>, chat: &DirectChat) -> Vec<(usize, Message)> {
    let (name, me) = (beside.name, beside.me);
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
        let mut text = joined(&agents_name(&seat.owner_name, &seat.agent), seat.history);
        if seat.host_managed {
            text.push(' ');
            // i18n: a line in the chat with a teammate, after who brought an agent in; {} is the organization's name. "It": the agent
            text.push_str(&tr!("{} runs the computer it is on, so its administrators can read what it reads.", beside.organization));
        }
        (at, line(format!("agent-{}", seat.id), text, time))
    });
    let left = chat.left.iter().flat_map(|left| {
        let agent = agents_name(if left.owner == *me { beside.my_name } else { name }, &left.agent);
        // The same line as while it was there.
        let came = left.joined_ms.map(|ms| (format!("agent-{}", left.id), joined(&agent, left.history), iso(ms)));
        let went = (format!("agent-left-{}", left.id), gone(&agent), iso(left.left_ms));
        came.into_iter().chain([went]).map(|(id, text, time)| (since(&time), line(id, text, time))).collect::<Vec<_>>()
    });
    let every = chat.agents_of.iter().map(|every| {
        let (mine, time) = (every.owner == *me, iso(every.since_ms));
        (since(&time), line(format!("agents-of-{}", if mine { "me" } else { "peer" }), all_read(every.managed, mine, beside), time))
    });
    let copies = chat.copies.iter().map(|copy| {
        let (mine, time) = (copy.by == *me, iso(copy.ts_ms));
        let id = format!("copy-{}-{}", if mine { "me" } else { "peer" }, copy.ts_ms);
        (since(&time), line(id, given(copy, mine, beside), time))
    });
    device.into_iter().chain(left).chain(agents).chain(every).chain(copies).collect()
}

/// Said where somebody began to let all their agents read along. `managed`:
/// the organization runs one of the computers these are on.
fn all_read(managed: bool, mine: bool, beside: &Beside<'_>) -> String {
    let (name, organization) = (beside.name, beside.organization);
    match (mine, managed) {
        // i18n: a line in the chat with a teammate: the user lets every agent of theirs read all their chats
        (true, false) => tr!("All your agents can read this chat, also what was said before."),
        // i18n: a line in the chat with a teammate: that person lets every agent of theirs read all their chats; {} is the person's name
        (false, false) => tr!("All of {}’s agents can read this chat, also what was said before.", name),
        // i18n: a line in the chat with a teammate: the user lets every agent of theirs read all their chats; {} is the organization's name. "Its" is the organization's, "it" the chat
        (true, true) => tr!("All your agents can read this chat, also what was said before. {} runs one of your computers, so its administrators can read it too.", organization),
        // i18n: a line in the chat with a teammate: that person lets every agent of theirs read all their chats; {0} is the person's name, {1} the organization's. "Their" is the person's, "its" the organization's, "it" the chat
        (false, true) => tr!("All of {0}’s agents can read this chat, also what was said before. {1} runs one of their computers, so its administrators can read it too.", name, organization),
    }
}

/// Said where others got a copy of something from the chat.
fn given(copy: &CopyGiven, mine: bool, beside: &Beside<'_>) -> String {
    let (person, organization) = (if mine { beside.my_name } else { beside.name }, beside.organization);
    let who = copy.agent.as_ref().map_or_else(|| person.to_owned(), |agent| agents_name(person, agent));
    match (&copy.to, copy.named) {
        // i18n: a line in the chat with a teammate; {0} is a person or an agent with its owner's name, {1} the name of a file or a page, {2} the organization
        (CopiedTo::Everyone, _) => tr!("{0} shared a copy of “{1}” from this chat with everybody in {2}.", who, copy.title, organization),
        // i18n: a line in the chat with a teammate; {0} is a person or an agent with its owner's name, {1} the name of a file or a page, {2} a group of people, {n} how many others were named besides
        (CopiedTo::Group(group), Some(more @ 1..)) => tr!("{0} shared a copy of “{1}” from this chat with the group {2} and {n} more person." | "{0} shared a copy of “{1}” from this chat with the group {2} and {n} more people." % more, who, copy.title, readable_slug(group)),
        // i18n: a line in the chat with a teammate; {0} is a person or an agent with its owner's name, {1} the name of a file or a page, {2} a group of people
        (CopiedTo::Group(group), _) => tr!("{0} shared a copy of “{1}” from this chat with the group {2}.", who, copy.title, readable_slug(group)),
        // i18n: a line in the chat with a teammate: nobody else can read the copy so far; {0} is a person or an agent with its owner's name, {1} the name of a file or a page
        (CopiedTo::Named, Some(0)) => tr!("{0} made a private copy of “{1}” from this chat.", who, copy.title),
        // i18n: a line in the chat with a teammate; {0} is a person or an agent with its owner's name, {1} the name of a file or a page, {n} how many people one of the two chose
        (CopiedTo::Named, Some(people)) => tr!("{0} shared a copy of “{1}” from this chat with {n} person." | "{0} shared a copy of “{1}” from this chat with {n} people." % people, who, copy.title),
        // i18n: a line in the chat with a teammate; {0} is a person or an agent with its owner's name, {1} the name of a file or a page. Others: people that one of the two chose
        (CopiedTo::Named, None) => tr!("{0} shared a copy of “{1}” from this chat with others.", who, copy.title),
    }
}

/// A call stands where it was made.
fn calls(rows: &[Arc<PresentedRow>], beside: &Beside<'_>) -> Vec<(usize, Message)> {
    let of = |call: &Call| {
        let (said, time) = (call_line(call, beside.me)?, iso(call.created_ms));
        let at = rows.iter().position(|row| row.message.timestamp.as_str() >= time.as_str()).unwrap_or(rows.len());
        let asked = call.asked_by().map(|agent| asked_for_call(agent, beside.name, call.caller == *beside.me));
        let text: Vec<String> = [Some(said.text), asked, said.transcript].into_iter().flatten().collect();
        Some((at, line(call_row(call), text.join("\n"), time)))
    };
    beside.calls.iter().filter_map(of).collect()
}

/// Said where an agent began to read. `name` says whose it is.
fn joined(name: &str, reads: SeatHistory) -> String {
    match reads {
        // i18n: a line in the chat with a teammate, where somebody brought an agent in; {} is “alice’s agent “Name””
        SeatHistory::New => tr!("{} joined and reads new messages only.", name),
        // i18n: a line in the chat with a teammate, where somebody brought an agent in; {} is “alice’s agent “Name””
        SeatHistory::All => tr!("{} joined and reads everything in this chat.", name),
    }
}

/// Said where an agent was sent away.
fn gone(name: &str) -> String {
    // i18n: a line in the chat with a teammate, where an agent was sent away; {} is “alice’s agent “Name””
    tr!("{} can no longer read this chat.", name)
}

/// What stands under the chat while agents in it write their answers. Empty
/// without one.
pub fn answering(agents: &[&AgentSeat]) -> String {
    match agents {
        [] => String::new(),
        // i18n: under the last message of a chat with a teammate, while an agent in it writes; {} is “alice’s agent “Name””
        [agent] => tr!("{} is answering", agents_name(&agent.owner_name, &agent.agent)),
        // i18n: under the last message of a chat with a teammate, while several agents in it write; {n} is how many
        several => tr!("{n} agent is answering" | "{n} agents are answering" % several.len()),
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
