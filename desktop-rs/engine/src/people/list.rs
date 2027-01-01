//! The list of chats with teammates: what each row of it says.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Call;
use clarp_core::people::agents_name;

use super::{People, now_ms};

/// Characters of a message in the list.
pub(super) const PREVIEW: usize = 120;

/// A line in the list of chats.
#[derive(Clone, PartialEq, Eq)]
pub struct PersonRow {
    pub chat: ChatKey,
    pub name: String,
    pub organization: String,
    pub color: Option<usize>,
    pub preview: String,
    /// One's own words.
    pub own: bool,
    /// The agent that said it, as it is named among people.
    pub agent: Option<String>,
    pub at_ms: i64,
    pub unread: i64,
    /// A message was refused, and the person has to say what happens to it.
    pub failed: bool,
    pub waiting: bool,
    pub muted: bool,
    /// False for somebody who has left.
    pub active: bool,
    pub now: OnTheLine,
    /// The last call, where nothing was said after it.
    pub called: Option<Called>,
}

/// A call that is over.
#[derive(Clone, PartialEq, Eq)]
pub struct Called {
    pub call: Call,
    /// The person is the one who called.
    pub mine: bool,
}

/// Whether this computer is in a call with somebody.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OnTheLine {
    #[default]
    Nobody,
    /// They call.
    Rings,
    /// They were called, and did not answer yet.
    IsCalled,
    Talks,
    /// And it is written down.
    IsTranscribed,
}

/// Without who it is and what was said: this ends up in messages.
impl std::fmt::Debug for PersonRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonRow").field("chat", &self.chat).field("unread", &self.unread).finish_non_exhaustive()
    }
}

impl People {
    /// Every chat something was said in, or somebody called, the newest first,
    /// over all organizations.
    pub fn chats(&self) -> Vec<PersonRow> {
        let now = now_ms();
        let (mut rows, lines) = (Vec::new(), self.on_the_line());
        for org in &self.orgs {
            let new = org.outbox.people().filter(|user| !org.chats.contains_key(*user));
            for user in org.chats.keys().chain(new) {
                let chat = org.chats.get(user).map(|known| &known.chat);
                let last = chat.and_then(|chat| chat.last.as_ref());
                let waiting = org.outbox.to(user).last();
                let call = chat.and_then(|chat| chat.last_call.as_ref());
                let called = call.is_some() || chat.is_some_and(|chat| chat.active_call.is_some());
                if last.is_none() && waiting.is_none() && !called {
                    continue;
                }
                let failed = org.outbox.to(user).any(|message| message.failure.is_some());
                let listed = chat.map_or(0, |chat| chat.last_activity_ms.max(last.map_or(0, |last| last.ts_ms)));
                rows.push(PersonRow {
                    now: lines.iter().find(|(chat, _)| *chat == org.chat_with(user)).map(|(_, now)| *now).unwrap_or_default(),
                    chat: org.chat_with(user),
                    name: org.name_of(user).to_owned(),
                    organization: org.name.clone(),
                    color: org.color,
                    preview: waiting.map_or_else(|| last.map(|last| last.preview.clone()).unwrap_or_default(), |message| {
                        message.text.chars().take(PREVIEW).collect()
                    }),
                    own: waiting.map_or_else(
                        || last.is_some_and(|last| last.from == org.me && last.agent.is_none() && last.written_by.is_none()),
                        |message| message.written_by.is_none(),
                    ),
                    agent: match (waiting, last) {
                        (Some(message), _) => message.written_by.as_ref().map(|agent| agents_name(org.my_name(), agent)),
                        (None, Some(last)) => {
                            let owner = if last.from == org.me { org.my_name() } else { org.name_of(user) };
                            last.agent.as_ref().or(last.written_by.as_ref()).map(|agent| agents_name(owner, agent))
                        }
                        (None, None) => None,
                    },
                    at_ms: waiting.map_or(listed, |message| message.at_ms.max(listed)),
                    unread: chat.map_or(0, |chat| chat.unread),
                    failed,
                    waiting: org.outbox.to(user).any(|message| message.failure.is_none()),
                    muted: chat.is_some_and(|chat| !chat.settings.notify || chat.settings.muted(now)),
                    active: chat.is_none_or(|chat| chat.peer.active),
                    called: call.filter(|call| waiting.is_none() && last.is_none_or(|last| last.ts_ms < call.created_ms)).map(|call| Called {
                        mine: call.caller == org.me,
                        call: call.clone(),
                    }),
                });
            }
        }
        rows.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.name.cmp(&b.name)).then_with(|| a.chat.cmp(&b.chat)));
        rows
    }
}
