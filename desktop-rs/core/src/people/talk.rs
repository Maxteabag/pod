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
/// organization has it. While the answer to one is missing, a message of
/// one's own that nobody here knows may be that one. It is shown when the
/// answer says which it is.
pub struct Talk {
    me: UserId,
    rows: Conversation,
    /// What the organization has, by its number in the chat.
    messages: BTreeMap<i64, DirectMessage>,
    /// Whether there are older ones than those.
    more: bool,
    /// The row of a message that was written here, by the message's ID.
    mine: HashMap<String, String>,
    /// Messages that may have arrived: their answer is missing.
    asked: HashSet<String>,
    /// One's own that may be one of those.
    unclear: BTreeMap<i64, DirectMessage>,
    /// There was more news than fits on a page.
    behind: bool,
    /// What people are called now. A message has the name it was signed with.
    names: HashMap<UserId, String>,
}

fn row_id(client_id: &str) -> String {
    format!("u-{client_id}")
}

fn iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Said over what an agent wrote in a person's name. `mine`: in that of who
/// reads it.
pub fn wrote_for(agent: &str, name: &str, mine: bool) -> String {
    if mine {
        // i18n: a teammate's chat, over a message: the user's agent wrote and sent it as the user; {} is the agent's name
        tr!("“{}” wrote this in your name", agent)
    } else {
        // i18n: a teammate's chat, over a message: a person's agent wrote and sent it as that person; {0} is the agent's name, {1} the person's
        tr!("“{0}” wrote this in {1}’s name", agent, name)
    }
}

/// How an agent in a chat of people is named, and never as a person.
pub fn agents_name(owner: &str, agent: &str) -> String {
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
            unclear: BTreeMap::new(),
            behind: false,
            names: HashMap::new(),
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
        let last = |messages: &BTreeMap<i64, _>| messages.keys().next_back().copied().unwrap_or(0);
        last(&self.messages).max(last(&self.unclear))
    }

    /// Whether the rows need to say who wrote them.
    pub fn several_speakers(&self) -> bool {
        self.messages.values().any(|message| message.agent.is_some() || message.written_by.is_some())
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
        let first = self.messages.keys().chain(self.unclear.keys()).min()?;
        self.more.then_some(DirectFrom::Before(*first))
    }

    /// Takes a page. True when there is more news than was on it: then the
    /// newest page is next, and what lies between is read by scrolling up.
    pub fn take(&mut self, from: DirectFrom, page: DirectPage) -> bool {
        let empty = self.last_seq() == 0;
        let kind = match from {
            DirectFrom::Newest => {
                self.behind = false;
                let first = page.messages.first().map(|message| message.seq);
                // A page that begins after what is held here leaves a hole.
                if empty || first.is_some_and(|first| first > self.last_seq() + 1) {
                    self.messages.clear();
                    self.unclear.clear();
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
        let (unclear, clear): (Vec<_>, Vec<_>) = page.messages.into_iter().partition(|message| self.may_be_asked(message));
        self.unclear.extend(unclear.into_iter().map(|message| (message.seq, message)));
        self.show(clear, kind);
        self.rows.set_loading(false);
        self.rows.set_error("");
        self.behind
    }

    fn may_be_asked(&self, message: &DirectMessage) -> bool {
        !self.asked.is_empty() && message.from == self.me && message.agent.is_none()
            && !self.messages.contains_key(&message.seq) && !self.mine.contains_key(&message.id)
    }

    fn show(&mut self, messages: Vec<DirectMessage>, kind: LoadKind) {
        let rows: Vec<Message> = messages.iter().map(|message| self.row(message)).collect();
        self.messages.extend(messages.into_iter().map(|message| (message.seq, message)));
        self.rows.apply_messages(rows, kind, self.more);
    }

    fn row_of<'a>(&'a self, message: &'a DirectMessage) -> &'a str {
        self.row_named(&message.id)
    }

    /// The row of message `id`. One written here keeps the row it had before
    /// it was sent.
    pub fn row_named<'a>(&'a self, id: &'a str) -> &'a str {
        self.mine.get(id).map_or(id, String::as_str)
    }

    /// Whether message `seq` lies in what is held here.
    pub fn reaches(&self, seq: i64) -> bool {
        self.messages.keys().chain(self.unclear.keys()).min().is_some_and(|first| *first <= seq)
    }

    /// Somebody has another name now, also beside what they wrote before.
    pub fn rename(&mut self, user: &UserId, name: &str) {
        if self.names.get(user).is_some_and(|known| known == name) {
            return;
        }
        self.names.insert(user.clone(), name.to_owned());
        let theirs = self.messages.values().filter(|message| message.from == *user);
        let rows: Vec<Message> = theirs.map(|message| self.row(message)).collect();
        if !rows.is_empty() {
            self.rows.apply_messages(rows, LoadKind::Delta, self.more);
        }
    }

    fn row(&self, message: &DirectMessage) -> Message {
        let own = message.from == self.me && message.agent.is_none();
        let name = self.names.get(&message.from).unwrap_or(&message.from_name);
        let sender = match (&message.agent, &message.written_by) {
            (Some(agent), _) => agents_name(name, agent),
            (None, Some(agent)) => wrote_for(agent, name, own),
            (None, None) if own => String::new(),
            (None, None) => name.clone(),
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
        if let Some(agent) = &message.written_by {
            self.rows.say_who_wrote(&message.client_id, wrote_for(agent, "", true));
        }
        // What was refused is no message there.
        if message.tried && message.failure.is_none() {
            self.asked.insert(message.client_id.clone());
        }
        if let Some(failure) = &message.failure {
            self.rows.mark_delivery_failed_because(&message.client_id, failure);
        }
    }

    /// It is on its way: until its answer, a message of one's own that is
    /// new here may be this one.
    pub fn sending(&mut self, client_id: &str) {
        self.asked.insert(client_id.to_owned());
    }

    pub fn sent(&mut self, client_id: &str, message: DirectMessage) {
        self.asked.remove(client_id);
        let row = row_id(client_id);
        // It was shown by itself, while nobody knew that it was this one.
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
        let read = self.unclear.remove(&message.seq).is_some();
        if read || message.seq <= self.last_seq() + 1 {
            self.messages.insert(message.seq, message);
        }
        self.clear_up();
    }

    pub fn failed(&mut self, client_id: &str, reason: &str) {
        self.asked.remove(client_id);
        self.rows.mark_delivery_failed_because(client_id, reason);
        self.clear_up();
    }

    fn clear_up(&mut self) {
        if self.asked.is_empty() && !self.unclear.is_empty() {
            let shown = std::mem::take(&mut self.unclear).into_values().collect();
            self.show(shown, LoadKind::Delta);
        }
    }

    /// Everything that is still to be sent was written. What may have been one
    /// of those that were sent meanwhile is shown.
    pub fn settle(&mut self) {
        self.clear_up();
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
            "unclear": self.unclear.values().map(message_to_json).collect::<Vec<_>>(),
            "more": self.more || skip > 0,
            "mine": mine,
        })
    }

    pub fn restore(me: UserId, saved: &Value) -> Option<Self> {
        let saved = saved.as_object().filter(|saved| saved.get("messages").is_some_and(Value::is_array))?;
        let mut talk = Self::new(me);
        talk.mine = object(saved, "mine").into_iter().filter_map(|(id, row)| Some((id, row.as_str()?.to_owned()))).collect();
        let read = |key: &str| array(saved, key).iter().filter_map(|row| parse_direct_message(row.as_object()?)).collect::<Vec<_>>();
        talk.more = boolean(saved, "more");
        talk.show(read("messages"), LoadKind::Replace);
        talk.unclear = read("unclear").into_iter().map(|message| (message.seq, message)).collect();
        Some(talk)
    }
}
