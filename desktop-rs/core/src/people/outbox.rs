//! What was written to teammates and has not arrived. It outlives the app, and
//! each message is sent under one name, so that it arrives once.

use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, array, boolean, integer, string};
use crate::org_client::Turn;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Outgoing {
    /// The name it is sent under, however often.
    pub client_id: String,
    pub text: String,
    pub files: Vec<OutgoingFile>,
    pub at_ms: i64,
    /// It was on its way once, and may have arrived.
    pub tried: bool,
    /// Why the organization did not take it. It is sent again when the person
    /// says so. Without it, the message goes as soon as it can.
    pub failure: Option<String>,
    /// The agent that wrote it in the person's name.
    pub written_by: Option<String>,
    /// Whose words made that agent write it.
    pub turn: Turn,
}

/// A file goes in two steps before its message, and each is done once.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutgoingFile {
    pub path: String,
    pub name: String,
    pub content_type: String,
    /// The organization has the bytes.
    pub media_id: Option<String>,
    /// And an artifact of them, which the message names.
    pub artifact_id: Option<String>,
}

/// One organization's, oldest first.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Outbox {
    waiting: Vec<(UserId, Outgoing)>,
}

impl Outbox {
    pub fn push(&mut self, to: UserId, message: Outgoing) {
        self.waiting.push((to, message));
    }

    pub fn to(&self, user: &UserId) -> impl Iterator<Item = &Outgoing> {
        self.waiting.iter().filter(move |(to, _)| to == user).map(|(_, message)| message)
    }

    pub fn all(&self) -> impl Iterator<Item = &Outgoing> {
        self.waiting.iter().map(|(_, message)| message)
    }

    /// Everybody something waits for.
    pub fn people(&self) -> impl Iterator<Item = &UserId> {
        let first = |at: usize, user: &UserId| !self.waiting[..at].iter().any(|(earlier, _)| earlier == user);
        self.waiting.iter().enumerate().filter(move |(at, (user, _))| first(*at, user)).map(|(_, (user, _))| user)
    }

    /// Puts what was written since after what was saved before.
    pub fn join(&mut self, later: Self) {
        self.waiting.extend(later.waiting);
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The first message of each chat that can go now. A later one never
    /// overtakes it, and one that was refused holds back nothing.
    pub fn due(&self) -> Vec<(UserId, Outgoing)> {
        let mut due: Vec<(UserId, Outgoing)> = Vec::new();
        for (to, message) in self.waiting.iter().filter(|(_, message)| message.failure.is_none()) {
            if !due.iter().any(|(user, _)| user == to) {
                due.push((to.clone(), message.clone()));
            }
        }
        due
    }

    pub fn find(&mut self, client_id: &str) -> Option<&mut Outgoing> {
        self.waiting.iter_mut().map(|(_, message)| message).find(|message| message.client_id == client_id)
    }

    /// It arrived, or was given up.
    pub fn remove(&mut self, client_id: &str) -> Option<Outgoing> {
        let at = self.waiting.iter().position(|(_, message)| message.client_id == client_id)?;
        Some(self.waiting.remove(at).1)
    }

    /// Everything to somebody whose chat is closed. What it was, so that its
    /// files can go too.
    pub fn forget(&mut self, user: &UserId) -> Vec<Outgoing> {
        self.waiting.extract_if(.., |(to, _)| to == user).map(|(_, message)| message).collect()
    }

    pub fn saved(&self) -> Value {
        let rows: Vec<Value> = self
            .waiting
            .iter()
            .map(|(to, message)| {
                json!({
                    "to": to.wire(), "client_id": message.client_id, "text": message.text, "at_ms": message.at_ms,
                    "tried": message.tried, "failure": message.failure,
                    "written_by": message.written_by, "turn": message.turn.word(),
                    "files": message.files.iter().map(|file| json!({
                        "path": file.path, "name": file.name, "content_type": file.content_type,
                        "media_id": file.media_id, "artifact_id": file.artifact_id,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({"waiting": rows})
    }

    pub fn restore(saved: &Value) -> Self {
        let rows = saved.as_object().map(|saved| array(saved, "waiting")).unwrap_or_default();
        let text = |row: &Object, key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
        let waiting = rows.iter().filter_map(Value::as_object).filter_map(|row| {
            let file = |file: &Object| OutgoingFile {
                path: string(file, "path"),
                name: string(file, "name"),
                content_type: string(file, "content_type"),
                media_id: text(file, "media_id"),
                artifact_id: text(file, "artifact_id"),
            };
            let message = Outgoing {
                client_id: text(row, "client_id")?,
                text: string(row, "text"),
                files: array(row, "files").iter().filter_map(Value::as_object).map(file).collect(),
                at_ms: integer(row, "at_ms"),
                tried: boolean(row, "tried"),
                failure: text(row, "failure"),
                written_by: text(row, "written_by"),
                turn: Turn::named(&string(row, "turn")),
            };
            Some((UserId::new(&string(row, "to"))?, message))
        });
        Self { waiting: waiting.collect() }
    }
}
