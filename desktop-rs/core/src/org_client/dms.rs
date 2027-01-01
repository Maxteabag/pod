//! Direct messages: a chat of two people that lives in their organization.
//! No Host is asked for one or told about it.

use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, array, boolean, integer, object, string};

use super::calls::CallNews;
use super::http::encode_segment;
use super::members::some;
use super::parse::{opt_string, string_vec};
use super::{OrgApiBuilder, OrgApiRequest};

/// The room two people's messages are in. Like a [`UserId`], it has no way to
/// become text outside this crate, so that it cannot be sent to a Host.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoomId(Arc<str>);

impl RoomId {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.into()))
    }

    pub(crate) fn wire(&self) -> &str {
        &self.0
    }

    pub(super) fn path(&self, rest: &str) -> String {
        format!("/v1/rooms/{}{rest}", encode_segment(&self.0))
    }

    /// The scope of an artifact that belongs to the chat.
    fn scope(&self) -> String {
        format!("room:{}", self.0)
    }
}

impl fmt::Debug for RoomId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RoomId(#{})", &super::sha256_hex(self.0.as_bytes())[..8])
    }
}

/// One direct chat as the list has it.
#[derive(Clone, PartialEq, Eq)]
pub struct DirectChat {
    pub room: RoomId,
    pub peer: DirectPeer,
    pub last: Option<DirectLast>,
    pub last_read_seq: i64,
    pub unread: i64,
    /// False once the other person has left. It can still be read.
    pub writable: bool,
    /// The agents were stopped here, until a person lets them go on.
    pub stopped: bool,
    pub settings: DirectSettings,
    pub seats: Vec<AgentSeat>,
    /// A call that rings or goes on.
    pub active_call: Option<CallNews>,
    /// Those of the two whose agents all read it, without being let in.
    pub agents_of: Vec<EveryAgent>,
    /// What one of the two gave to others.
    pub copies: Vec<CopyGiven>,
    /// When the other person began to read this on a new device, if this
    /// person was not told of it before.
    pub new_device_ms: Option<i64>,
    pub last_activity_ms: i64,
}

impl DirectChat {
    /// The agents that sit in it: they read along, and answer when asked.
    pub fn agents(&self) -> impl Iterator<Item = &AgentSeat> {
        self.seats.iter().filter(|seat| seat.state == SeatState::Active)
    }
}

/// Without who it is with and what was said: this ends up in messages.
impl fmt::Debug for DirectChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectChat")
            .field("room", &self.room)
            .field("peer", &self.peer.user)
            .field("last_seq", &self.last.as_ref().map(|last| last.seq))
            .field("unread", &self.unread)
            .field("writable", &self.writable)
            .finish_non_exhaustive()
    }
}

/// One of the two lets all their agents read the chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EveryAgent {
    pub owner: UserId,
    /// Since when, where the organization says it.
    pub since_ms: i64,
    /// The organization runs one of the computers that read along, so its
    /// administrators can read what it reads.
    pub managed: bool,
}

/// Others were given a copy of something that was shared in the chat.
#[derive(Clone, PartialEq, Eq)]
pub struct CopyGiven {
    pub by: UserId,
    /// The agent that did it for them.
    pub agent: Option<String>,
    pub title: String,
    pub to: CopiedTo,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedTo {
    Everyone,
    Group(String),
    /// People who were chosen one by one.
    Some,
}

/// Without what it was: this ends up in messages.
impl fmt::Debug for CopyGiven {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CopyGiven").field("by", &self.by).field("ts_ms", &self.ts_ms).finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DirectPeer {
    pub user: UserId,
    pub name: String,
    pub active: bool,
    pub picture: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DirectLast {
    pub seq: i64,
    pub from: UserId,
    /// Set when an agent of `from` said it.
    pub agent: Option<String>,
    /// The agent that wrote it in the name of `from`.
    pub written_by: Option<String>,
    pub preview: String,
    pub ts_ms: i64,
}

impl fmt::Debug for DirectLast {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectLast").field("seq", &self.seq).field("from", &self.from).finish_non_exhaustive()
    }
}

/// What one person has chosen for one chat. The other never learns of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectSettings {
    pub muted_until: Option<i64>,
    pub notify: bool,
    pub ring: bool,
    pub transcribe: Transcribe,
}

impl Default for DirectSettings {
    fn default() -> Self {
        Self { muted_until: None, notify: true, ring: true, transcribe: Transcribe::Ask }
    }
}

/// "Until I turn it on again".
pub const MUTED_FOR_GOOD: i64 = 253_402_300_799_000;

impl DirectSettings {
    pub fn muted(&self, now_ms: i64) -> bool {
        self.muted_until.is_some_and(|until| until > now_ms)
    }

    /// As they are once these changes are saved.
    pub fn with(mut self, changes: &[DirectSetting]) -> Self {
        for change in changes {
            match *change {
                DirectSetting::MutedUntil(until) => self.muted_until = until,
                DirectSetting::Notify(on) => self.notify = on,
                DirectSetting::Ring(on) => self.ring = on,
                DirectSetting::Transcribe(choice) => self.transcribe = choice,
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transcribe {
    /// As the person answered for the whole organization.
    Default,
    /// Also for a word this app does not know: it is no consent.
    #[default]
    Ask,
    Always,
    Never,
}

impl Transcribe {
    fn read(word: &str) -> Self {
        match word {
            "default" => Self::Default,
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Ask,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Ask => "ask",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectSetting {
    MutedUntil(Option<i64>),
    Notify(bool),
    Ring(bool),
    Transcribe(Transcribe),
}

/// Somebody's agent in a chat of two people.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentSeat {
    pub id: String,
    pub owner: UserId,
    pub owner_name: String,
    pub host_id: String,
    /// The organization runs the computer the agent is on.
    pub host_managed: bool,
    pub agent: String,
    pub history: SeatHistory,
    pub state: SeatState,
    pub since_ms: i64,
    /// The last message that it does not see.
    pub unread: i64,
}

impl fmt::Debug for AgentSeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentSeat").field("owner", &self.owner).field("state", &self.state).finish_non_exhaustive()
    }
}

/// What an agent may read of a chat it was invited to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SeatHistory {
    /// What is written after it came.
    New,
    /// Everything: messages, files and call transcripts, also from before it
    /// came.
    #[default]
    All,
}

impl SeatHistory {
    fn word(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::All => "all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatState {
    /// The agent asks to join. Its owner has not answered.
    Requested,
    Active,
    Declined,
    Removed,
    Unknown,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DirectMessage {
    pub id: String,
    pub seq: i64,
    pub from: UserId,
    pub from_name: String,
    /// Set when an agent of `from` wrote it.
    pub agent: Option<String>,
    /// The agent that wrote it in the name of `from`, who asked for that or
    /// lets it.
    pub written_by: Option<String>,
    pub body: String,
    pub reply_to: Option<String>,
    pub artifacts: Vec<String>,
    pub ts_ms: i64,
    pub room: RoomId,
}

/// Without what it says: this ends up in messages.
impl fmt::Debug for DirectMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectMessage")
            .field("seq", &self.seq)
            .field("from", &self.from)
            .field("agent", &self.agent.is_some())
            .finish_non_exhaustive()
    }
}

/// Oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPage {
    pub messages: Vec<DirectMessage>,
    /// In the direction that was asked for.
    pub more: bool,
}

/// Newest first, over all chats or one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectSearch {
    pub messages: Vec<DirectMessage>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectFrom {
    Newest,
    Before(i64),
    After(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectChange {
    Read,
    Settings,
    Agents,
    Closed,
    Device,
    /// Something a later server has a word for.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgDirectChange {
    pub room: RoomId,
    pub change: DirectChange,
}

pub(super) fn direct_change(data: &Object) -> Option<OrgDirectChange> {
    Some(OrgDirectChange {
        room: RoomId::new(&string(data, "room_id"))?,
        change: match string(data, "change").as_str() {
            "read" => DirectChange::Read,
            "settings" => DirectChange::Settings,
            "agents" => DirectChange::Agents,
            "closed" => DirectChange::Closed,
            "device" => DirectChange::Device,
            _ => DirectChange::Other,
        },
    })
}

// ---- answers

pub fn parse_direct_chat(obj: &Object) -> Option<DirectChat> {
    let peer = object(obj, "peer");
    // The list gives the peer's status; what is not said is no reason to
    // think somebody has left.
    let person = super::parse_member(&peer)?;
    let last = object(obj, "last_message");
    let said = array(obj, "notices");
    let notices: Vec<&Object> = said.iter().filter_map(Value::as_object).collect();
    let of = |kind: &'static str| notices.iter().filter(move |notice| string(notice, "type") == kind);
    let new_device = of("new_device").next_back().map(|notice| integer(notice, "ts_ms"));
    let every = |owner: UserId| {
        let since = of("agents_read").rfind(|notice| string(notice, "user_id") == owner.wire());
        EveryAgent { since_ms: since.map_or(0, |notice| integer(notice, "ts_ms")), managed: since.is_some_and(|notice| boolean(notice, "host_managed")), owner }
    };
    let copy = |notice: &&Object| {
        let scope = string(notice, "scope");
        Some(CopyGiven {
            by: UserId::new(&string(notice, "user_id"))?,
            agent: opt_string(notice, "by_agent"),
            title: string(notice, "title"),
            to: match scope.strip_prefix("group:") {
                Some(group) => CopiedTo::Group(group.to_owned()),
                None if scope == "org" => CopiedTo::Everyone,
                None => CopiedTo::Some,
            },
            ts_ms: integer(notice, "ts_ms"),
        })
    };
    Some(DirectChat {
        room: RoomId::new(&string(obj, "room_id"))?,
        peer: DirectPeer { user: person.user, name: person.name, active: person.active, picture: person.picture },
        last: UserId::new(&string(&last, "from_user_id")).map(|from| DirectLast {
            seq: integer(&last, "seq"),
            from,
            agent: opt_string(&last, "from_agent"),
            written_by: opt_string(&last, "written_by_agent"),
            preview: string(&last, "preview"),
            ts_ms: integer(&last, "ts_ms"),
        }),
        last_read_seq: integer(obj, "last_read_seq"),
        unread: integer(obj, "unread").max(0),
        writable: boolean(obj, "writable"),
        stopped: boolean(obj, "stopped"),
        settings: settings(&object(obj, "settings")),
        seats: parse_seats(obj),
        active_call: obj.get("active_call").and_then(Value::as_object).and_then(super::calls::call_news),
        agents_of: string_vec(obj, "agents_of").iter().filter_map(|user| UserId::new(user)).map(every).collect(),
        copies: of("shared").filter_map(copy).collect(),
        new_device_ms: new_device,
        last_activity_ms: integer(obj, "last_activity_ms"),
    })
}

pub fn parse_direct_chats(obj: &Object) -> Vec<DirectChat> {
    array(obj, "dms").iter().filter_map(|row| parse_direct_chat(row.as_object()?)).collect()
}

fn settings(obj: &Object) -> DirectSettings {
    DirectSettings {
        muted_until: obj.get("muted_until").and_then(Value::as_i64),
        // A word from a later server hides no message and silences no call.
        notify: string(obj, "notify") != "none",
        ring: string(obj, "calls") != "silent",
        transcribe: Transcribe::read(&string(obj, "transcribe")),
    }
}

pub fn parse_direct_settings(obj: &Object) -> Option<DirectSettings> {
    obj.get("settings").and_then(Value::as_object).map(settings)
}

pub fn parse_seat(obj: &Object) -> Option<AgentSeat> {
    Some(AgentSeat {
        id: opt_string(obj, "seat_id")?,
        owner: UserId::new(&string(obj, "owner_user_id"))?,
        owner_name: string(obj, "owner_display_name"),
        host_id: string(obj, "host_id"),
        host_managed: boolean(obj, "host_managed"),
        agent: string(obj, "agent_name"),
        history: if string(obj, "history") == "all" { SeatHistory::All } else { SeatHistory::New },
        state: match string(obj, "state").as_str() {
            "requested" => SeatState::Requested,
            "active" => SeatState::Active,
            "declined" => SeatState::Declined,
            "removed" => SeatState::Removed,
            _ => SeatState::Unknown,
        },
        since_ms: integer(obj, "created_at"),
        unread: integer(obj, "from_seq"),
    })
}

pub fn parse_seats(obj: &Object) -> Vec<AgentSeat> {
    array(obj, "agents").iter().filter_map(|row| parse_seat(row.as_object()?)).collect()
}

pub fn parse_direct_message(obj: &Object) -> Option<DirectMessage> {
    Some(DirectMessage {
        id: opt_string(obj, "id")?,
        seq: integer(obj, "seq"),
        from: UserId::new(&string(obj, "from_user_id"))?,
        from_name: string(obj, "from_display_name"),
        agent: opt_string(obj, "from_agent"),
        written_by: opt_string(obj, "written_by_agent"),
        body: string(obj, "body"),
        reply_to: opt_string(obj, "reply_to"),
        artifacts: string_vec(obj, "artifacts"),
        ts_ms: integer(obj, "ts_ms"),
        room: RoomId::new(&string(obj, "room_id"))?,
    })
}

fn messages(obj: &Object) -> Vec<DirectMessage> {
    array(obj, "messages").iter().filter_map(|row| parse_direct_message(row.as_object()?)).collect()
}

pub fn parse_direct_page(obj: &Object) -> DirectPage {
    DirectPage { messages: messages(obj), more: boolean(obj, "has_more") }
}

pub fn parse_direct_search(obj: &Object) -> DirectSearch {
    DirectSearch { messages: messages(obj), next: opt_string(obj, "next_before") }
}

/// How far this person has read a chat, and what is left.
pub fn parse_read_mark(obj: &Object) -> Option<(i64, i64)> {
    obj.contains_key("last_read_seq").then(|| (integer(obj, "last_read_seq"), integer(obj, "unread").max(0)))
}

/// The message as this computer saves it, which [`parse_direct_message`] reads.
pub(crate) fn message_to_json(message: &DirectMessage) -> Value {
    json!({
        "id": message.id, "seq": message.seq, "room_id": message.room.wire(),
        "from_user_id": message.from.wire(), "from_display_name": message.from_name,
        "from_agent": message.agent, "written_by_agent": message.written_by, "body": message.body, "reply_to": message.reply_to,
        "artifacts": message.artifacts, "ts_ms": message.ts_ms,
    })
}

/// A chat as this computer saves it, which [`parse_direct_chat`] reads. A call
/// is over by the time it is read again.
pub(crate) fn chat_to_json(chat: &DirectChat) -> Value {
    json!({
        "room_id": chat.room.wire(),
        "peer": {
            "user_id": chat.peer.user.wire(), "display_name": chat.peer.name,
            "status": if chat.peer.active { "active" } else { "inactive" },
            "avatar_url": chat.peer.picture.as_ref().map(|version| super::members::picture_link(version)),
        },
        "last_message": chat.last.as_ref().map(|last| json!({
            "seq": last.seq, "from_user_id": last.from.wire(), "from_agent": last.agent,
            "written_by_agent": last.written_by, "preview": last.preview, "ts_ms": last.ts_ms,
        })),
        "last_read_seq": chat.last_read_seq, "unread": chat.unread,
        "writable": chat.writable, "stopped": chat.stopped,
        "settings": Value::Object(settings_body(&[
            DirectSetting::MutedUntil(chat.settings.muted_until),
            DirectSetting::Notify(chat.settings.notify),
            DirectSetting::Ring(chat.settings.ring),
            DirectSetting::Transcribe(chat.settings.transcribe),
        ])),
        "agents": chat.seats.iter().map(|seat| json!({
            "seat_id": seat.id, "owner_user_id": seat.owner.wire(), "owner_display_name": seat.owner_name,
            "host_id": seat.host_id, "host_managed": seat.host_managed, "agent_name": seat.agent,
            "history": seat.history.word(), "created_at": seat.since_ms, "from_seq": seat.unread,
            "state": match seat.state {
                SeatState::Requested => "requested",
                SeatState::Active => "active",
                SeatState::Declined => "declined",
                SeatState::Removed => "removed",
                SeatState::Unknown => "",
            },
        })).collect::<Vec<_>>(),
        "agents_of": chat.agents_of.iter().map(|every| every.owner.wire()).collect::<Vec<_>>(),
        "notices": notices_of(chat),
        "last_activity_ms": chat.last_activity_ms,
    })
}

/// Who reads along, and what was given away, is said without the
/// organization too.
fn notices_of(chat: &DirectChat) -> Vec<Value> {
    let every = chat.agents_of.iter().map(|every| json!({
        "type": "agents_read", "user_id": every.owner.wire(), "host_managed": every.managed, "ts_ms": every.since_ms,
    }));
    let copies = chat.copies.iter().map(|copy| {
        let scope = match &copy.to {
            CopiedTo::Everyone => "org".to_owned(),
            CopiedTo::Group(group) => format!("group:{group}"),
            CopiedTo::Some => "private".to_owned(),
        };
        json!({"type": "shared", "user_id": copy.by.wire(), "by_agent": copy.agent, "title": copy.title, "scope": scope, "ts_ms": copy.ts_ms})
    });
    every.chain(copies).collect()
}

// ---- requests

fn settings_body(changes: &[DirectSetting]) -> Object {
    let mut body = Map::new();
    for change in changes {
        let (field, value) = match *change {
            DirectSetting::MutedUntil(until) => ("muted_until", json!(until)),
            DirectSetting::Notify(on) => ("notify", json!(if on { "all" } else { "none" })),
            DirectSetting::Ring(on) => ("calls", json!(if on { "ring" } else { "silent" })),
            DirectSetting::Transcribe(choice) => ("transcribe", json!(choice.word())),
        };
        body.insert(field.into(), value);
    }
    body
}

/// A message to be posted.
#[derive(Clone, Copy)]
pub struct DirectPost<'a> {
    pub body: &'a str,
    /// The names of the agents it is for. No other agent answers it.
    pub agents: &'a [String],
    pub artifacts: &'a [String],
    /// Makes sending it again harmless: the server answers with the message
    /// it already has.
    pub client_id: &'a str,
    /// The agent that wrote it in the person's name.
    pub written_by: Option<&'a str>,
}

impl OrgApiBuilder {
    pub fn direct_chats(&self) -> OrgApiRequest {
        self.get(self.endpoint("/v1/dms"))
    }

    /// The one chat with this person, made if there was none.
    pub fn open_direct(&self, user: &UserId) -> OrgApiRequest {
        self.send("POST", "/v1/dms", Some(json!({"user_id": user.wire()})))
    }

    pub fn direct_history(&self, room: &RoomId, from: DirectFrom, limit: usize) -> OrgApiRequest {
        let place = match from {
            DirectFrom::Newest => ("tail", "1".to_owned()),
            DirectFrom::Before(seq) => ("before_seq", seq.to_string()),
            DirectFrom::After(seq) => ("after_seq", seq.to_string()),
        };
        self.get(self.endpoint_with_query(&room.path("/history"), &[place, ("limit", some(limit))]))
    }

    pub fn post_direct(&self, room: &RoomId, post: &DirectPost<'_>) -> OrgApiRequest {
        let mut message = Map::new();
        message.insert("body".into(), json!(post.body));
        message.insert("client_message_id".into(), json!(post.client_id));
        if !post.agents.is_empty() {
            let mentions: Vec<String> = post.agents.iter().map(|name| format!("@{name}")).collect();
            message.insert("mentions".into(), json!(mentions));
        }
        if !post.artifacts.is_empty() {
            message.insert("artifacts".into(), json!(post.artifacts));
        }
        if let Some(agent) = post.written_by {
            message.insert("written_by_agent".into(), json!(agent));
        }
        self.send("POST", &room.path("/messages"), Some(Value::Object(message)))
    }

    /// The mark only moves forward.
    pub fn mark_read(&self, room: &RoomId, seq: i64) -> OrgApiRequest {
        self.send("PUT", &room.path("/read"), Some(json!({"seq": seq})))
    }

    pub fn direct_settings(&self, room: &RoomId, changes: &[DirectSetting]) -> OrgApiRequest {
        self.send("PATCH", &room.path("/settings"), Some(Value::Object(settings_body(changes))))
    }

    pub fn search_direct(&self, query: &str, room: Option<&RoomId>, before: Option<&str>, limit: usize) -> OrgApiRequest {
        self.get(self.endpoint_with_query("/v1/dms/search", &[
            ("q", query.to_owned()),
            ("room_id", room.map(|room| room.wire().to_owned()).unwrap_or_default()),
            ("before", before.unwrap_or_default().to_owned()),
            ("limit", some(limit)),
        ]))
    }

    pub fn seats(&self, room: &RoomId) -> OrgApiRequest {
        self.get(self.endpoint(&room.path("/agents")))
    }

    /// Only a person's own app can do this, never a Host for its owner.
    pub fn invite_agent(&self, room: &RoomId, host_id: &str, agent: &str, history: SeatHistory) -> OrgApiRequest {
        let body = json!({"host_id": host_id, "agent_name": agent, "history": history.word()});
        self.send("POST", &room.path("/agents"), Some(body))
    }

    /// Answers an agent that asks to join: yes with what it may read, or no.
    pub fn answer_seat(&self, room: &RoomId, seat_id: &str, yes: Option<SeatHistory>) -> OrgApiRequest {
        let body = match yes {
            Some(history) => json!({"answer": "yes", "history": history.word()}),
            None => json!({"answer": "no"}),
        };
        self.send("POST", &room.path(&format!("/agents/{}/answer", encode_segment(seat_id))), Some(body))
    }

    pub fn remove_seat(&self, room: &RoomId, seat_id: &str) -> OrgApiRequest {
        self.send("DELETE", &room.path(&format!("/agents/{}", encode_segment(seat_id))), None)
    }

    /// Stops the agents in the chat. Nobody can stop the other person.
    pub fn stop_direct(&self, room: &RoomId) -> OrgApiRequest {
        self.send("POST", &room.path("/stop"), Some(json!({})))
    }

    pub fn resume_direct(&self, room: &RoomId) -> OrgApiRequest {
        self.send("POST", &room.path("/resume"), Some(json!({})))
    }

    /// A file that only the people in this chat can open.
    pub fn upload_direct_file(&self, room: &RoomId, content_type: &str) -> OrgApiRequest {
        let url = self.endpoint_with_query("/v1/media", &[("room_id", room.wire().to_owned())]);
        self.upload("POST", url, content_type)
    }

    pub fn publish_direct_file(&self, room: &RoomId, title: &str, media_id: &str) -> OrgApiRequest {
        let body = json!({"title": title, "media_id": media_id, "scope": room.scope(), "source_room_id": room.wire()});
        self.send("POST", "/v1/artifacts", Some(body))
    }

    /// The files, artifacts and transcripts of this chat.
    pub fn direct_artifacts(&self, room: &RoomId, query: &str) -> OrgApiRequest {
        self.get(self.endpoint_with_query("/v1/artifacts", &[("scope", room.scope()), ("q", query.to_owned())]))
    }
}
