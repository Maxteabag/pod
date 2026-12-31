//! One chat with a teammate as the rows of an ordinary [`Conversation`].

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, SecondsFormat};
use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::conversation::{Conversation, LoadKind, Op};
use crate::json::{array, boolean, object};
use crate::org_client::{DirectFrom, DirectMessage, DirectPage, message_to_json, parse_direct_message};
use crate::protocol::Message;
use crate::tr;

use super::Outgoing;

/// How many of a chat's messages this computer keeps between runs.
pub const SAVED_MESSAGES: usize = 200;

/// A message written here is shown at once, and keeps its row when the
/// organization has it. A page that has a message of one's own nobody here
/// knows may be the one being sent right now: it waits for that answer, which
/// says which it is.
pub struct Talk {
    me: UserId,
    rows: Conversation,
    /// What the organization has, by its number in the chat.
    messages: BTreeMap<i64, DirectMessage>,
    /// Whether there are older ones than those.
    more: bool,
    /// The row of a message that was written here, by the message's ID.
    mine: HashMap<String, String>,
    /// Messages whose answer is on its way.
    asked: HashSet<String>,
    held: Vec<(DirectFrom, DirectPage)>,
    /// There was more news than fits on a page.
    behind: bool,
}

fn row_id(client_id: &str) -> String {
    format!("u-{client_id}")
}

fn iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// How an agent in a chat of people is named, and never as a person.
pub(crate) fn agents_name(owner: &str, agent: &str) -> String {
    // i18n: a teammate's chat, who wrote a message: {0} is a person's name, {1} the name of their agent
    tr!("{0}’s agent “{1}”", owner, agent)
}

impl Talk {
    pub fn new(me: UserId) -> Self {
        Self {
            me,
            rows: Conversation::new(),
            messages: BTreeMap::new(),
            more: false,
            mine: HashMap::new(),
            asked: HashSet::new(),
            held: Vec::new(),
            behind: false,
        }
    }

    pub fn conversation(&self) -> &Conversation {
        &self.rows
    }

    /// For what is only shown: that it is being read, and why it could not be.
    pub fn conversation_mut(&mut self) -> &mut Conversation {
        &mut self.rows
    }

    pub fn take_ops(&mut self) -> Vec<Op> {
        self.rows.take_ops()
    }

    pub fn messages(&self) -> impl DoubleEndedIterator<Item = &DirectMessage> {
        self.messages.values()
    }

    pub fn message(&self, row: &str) -> Option<&DirectMessage> {
        self.messages.values().find(|message| self.row_of(message) == row)
    }

    /// The number of the newest message held here, 0 without one.
    pub fn last_seq(&self) -> i64 {
        self.messages.keys().next_back().copied().unwrap_or(0)
    }

    /// Whether the rows need to say who wrote them.
    pub fn several_speakers(&self) -> bool {
        self.messages.values().any(|message| message.agent.is_some())
    }

    /// The artifacts that came with messages, each with its message's row.
    pub fn artifacts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.messages.values().flat_map(|message| {
            message.artifacts.iter().map(|artifact| (self.row_of(message), artifact.as_str()))
        })
    }

    // ---- what to ask for

    /// The page that brings this chat up to date.
    pub fn next(&self) -> DirectFrom {
        match self.last_seq() {
            0 => DirectFrom::Newest,
            _ if self.behind => DirectFrom::Newest,
            seq => DirectFrom::After(seq),
        }
    }

    /// The page above what is held here, if there is one.
    pub fn older(&self) -> Option<DirectFrom> {
        let first = self.messages.keys().next()?;
        self.more.then_some(DirectFrom::Before(*first))
    }

    /// Takes a page. True when there is more news than was on it: then the
    /// newest page is next, and what lies between is read by scrolling up.
    pub fn take(&mut self, from: DirectFrom, page: DirectPage) -> bool {
        let unknown = |message: &DirectMessage| {
            message.from == self.me && message.agent.is_none() && !self.messages.contains_key(&message.seq)
                && !self.mine.contains_key(&message.id)
        };
        if !self.asked.is_empty() && page.messages.iter().any(unknown) {
            self.held.push((from, page));
            return false;
        }
        self.apply(from, page)
    }

    fn apply(&mut self, from: DirectFrom, page: DirectPage) -> bool {
        let rows: Vec<Message> = page.messages.iter().map(|message| self.row(message)).collect();
        let kind = match from {
            DirectFrom::Newest => {
                self.behind = false;
                let first = page.messages.first().map(|message| message.seq);
                // A page that begins after what is held here leaves a hole.
                let hole = !self.messages.is_empty() && first.is_some_and(|first| first > self.last_seq() + 1);
                if self.messages.is_empty() || hole {
                    self.messages.clear();
                    self.more = page.more;
                    LoadKind::Replace
                } else {
                    LoadKind::Delta
                }
            }
            DirectFrom::Before(_) => {
                self.more = page.more;
                LoadKind::Older
            }
            DirectFrom::After(_) => {
                self.behind = page.more;
                LoadKind::Delta
            }
        };
        self.messages.extend(page.messages.into_iter().map(|message| (message.seq, message)));
        self.rows.apply_messages(rows, kind, self.more);
        self.behind
    }

    fn row_of<'a>(&'a self, message: &'a DirectMessage) -> &'a str {
        self.mine.get(&message.id).map_or(&message.id, String::as_str)
    }

    fn row(&self, message: &DirectMessage) -> Message {
        let own = message.from == self.me && message.agent.is_none();
        let sender = match &message.agent {
            Some(agent) => agents_name(&message.from_name, agent),
            None if own => String::new(),
            None => message.from_name.clone(),
        };
        Message {
            id: self.row_of(message).to_owned(),
            role: if own { "user" } else { "assistant" }.into(),
            text: message.body.clone(),
            // As it was written: a person's words hold no tags for this app.
            display_text: message.body.clone(),
            timestamp: iso(message.ts_ms),
            sender_name: sender,
            revision: message.seq,
            ..Message::default()
        }
    }

    // ---- what is written here

    /// Shows a message that is to be sent, or could not be.
    pub fn write(&mut self, message: &Outgoing) {
        if self.rows.index_of(&row_id(&message.client_id)).is_some() {
            return;
        }
        self.rows.add_waiting(&message.client_id, &message.text, &iso(message.at_ms));
        if let Some(failure) = &message.failure {
            self.rows.mark_delivery_failed_because(&message.client_id, failure);
        }
    }

    /// It is on its way: until its answer, a message of one's own on a page
    /// may be this one.
    pub fn sending(&mut self, client_id: &str) {
        self.asked.insert(client_id.to_owned());
    }

    pub fn sent(&mut self, client_id: &str, message: DirectMessage) {
        self.asked.remove(client_id);
        let row = row_id(client_id);
        // Somebody may have read it before this answer came.
        if self.row_of(&message) != row {
            let shown = self.row_of(&message).to_owned();
            self.rows.forget_row(&shown);
        }
        self.mine.insert(message.id.clone(), row);
        let row = self.row(&message);
        self.rows.apply_messages(vec![row], LoadKind::Delta, self.more);
        self.rows.confirm_delivery(client_id);
        // The next page begins after the newest message held here, and must
        // not skip one that was written before this one and is not read yet.
        if message.seq <= self.last_seq() + 1 {
            self.messages.insert(message.seq, message);
        }
        self.release();
    }

    /// No answer came. It is sent again later, under the same name.
    pub fn waits(&mut self, client_id: &str) {
        self.asked.remove(client_id);
        self.release();
    }

    pub fn failed(&mut self, client_id: &str, reason: &str) {
        self.asked.remove(client_id);
        self.rows.mark_delivery_failed_because(client_id, reason);
        self.release();
    }

    fn release(&mut self) {
        if self.asked.is_empty() {
            for (from, page) in std::mem::take(&mut self.held) {
                self.apply(from, page);
            }
        }
    }

    /// Puts a refused message back on its way. The name it is sent under.
    pub fn again(&mut self, row: &str) -> Option<String> {
        self.rows.resend_failed(row).map(|(client_id, _)| client_id)
    }

    /// Takes a refused message away. The name it was to be sent under.
    pub fn drop_failed(&mut self, row: &str) -> Option<String> {
        self.rows.take_failed_message_for_retry(row)?;
        row.strip_prefix("u-").map(str::to_owned)
    }

    // ---- between runs

    /// The newest messages the organization has. What was not sent is in the
    /// [`Outbox`](super::Outbox), and only there.
    pub fn saved(&self) -> Value {
        let skip = self.messages.len().saturating_sub(SAVED_MESSAGES);
        let kept: Vec<_> = self.messages.values().skip(skip).collect();
        let mine: serde_json::Map<_, _> = kept
            .iter()
            .filter_map(|message| Some((message.id.clone(), json!(self.mine.get(&message.id)?))))
            .collect();
        json!({
            "messages": kept.iter().map(|message| message_to_json(message)).collect::<Vec<_>>(),
            "more": self.more || skip > 0,
            "mine": mine,
        })
    }

    pub fn restore(me: UserId, saved: &Value) -> Option<Self> {
        let saved = saved.as_object().filter(|saved| saved.get("messages").is_some_and(Value::is_array))?;
        let mut talk = Self::new(me);
        talk.mine = object(saved, "mine").into_iter().filter_map(|(id, row)| Some((id, row.as_str()?.to_owned()))).collect();
        let messages = array(saved, "messages").iter().filter_map(|row| parse_direct_message(row.as_object()?)).collect();
        talk.apply(DirectFrom::Newest, DirectPage { messages, more: boolean(saved, "more") });
        Some(talk)
    }
}
