//! Files that wait with the draft of a chat until its message is sent. Each
//! is a copy of this app's own, so that it goes as it was when it was attached.

use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, array, string};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    /// The copy.
    pub path: String,
    pub name: String,
    pub content_type: String,
    /// It is being copied, and cannot go before that is done.
    pub copying: bool,
    /// Why it cannot be sent.
    pub problem: Option<String>,
}

/// Without its name: this ends up in messages.
impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attachment").field("id", &self.id).field("copying", &self.copying).finish_non_exhaustive()
    }
}

/// One organization's, in the order they were attached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachments {
    files: Vec<(UserId, Attachment)>,
}

impl Attachments {
    pub fn add(&mut self, to: UserId, file: Attachment) {
        self.files.push((to, file));
    }

    pub fn to(&self, user: &UserId) -> impl Iterator<Item = &Attachment> {
        self.files.iter().filter(move |(to, _)| to == user).map(|(_, file)| file)
    }

    /// Everybody something waits for, once for each file.
    pub fn people(&self) -> impl Iterator<Item = &UserId> {
        self.files.iter().map(|(to, _)| to)
    }

    pub fn all(&self) -> impl Iterator<Item = &Attachment> {
        self.files.iter().map(|(_, file)| file)
    }

    pub fn find(&mut self, id: &str) -> Option<&mut Attachment> {
        self.files.iter_mut().map(|(_, file)| file).find(|file| file.id == id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Attachment> {
        let at = self.files.iter().position(|(_, file)| file.id == id)?;
        Some(self.files.remove(at).1)
    }

    /// All of a chat's: they go with its message, or with the chat.
    pub fn take(&mut self, user: &UserId) -> Vec<Attachment> {
        self.files.extract_if(.., |(to, _)| to == user).map(|(_, file)| file).collect()
    }

    /// Leaves out all others. True when there were some.
    pub fn retain(&mut self, keep: impl Fn(&Attachment) -> bool) -> bool {
        let before = self.files.len();
        self.files.retain(|(_, file)| keep(file));
        self.files.len() < before
    }

    /// Puts what was attached since after what was saved before.
    pub fn join(&mut self, later: Self) {
        self.files.extend(later.files);
    }

    /// Without those that are still being copied: they are not there yet.
    pub fn saved(&self) -> Value {
        let rows = self.files.iter().filter(|(_, file)| !file.copying).map(|(to, file)| {
            json!({
                "to": to.wire(), "id": file.id, "path": file.path, "name": file.name,
                "content_type": file.content_type, "problem": file.problem,
            })
        });
        json!({"attached": rows.collect::<Vec<_>>()})
    }

    pub fn restore(saved: &Value) -> Self {
        let rows = saved.as_object().map(|saved| array(saved, "attached")).unwrap_or_default();
        let file = |row: &Object| {
            let file = Attachment {
                id: string(row, "id"),
                path: string(row, "path"),
                name: string(row, "name"),
                content_type: string(row, "content_type"),
                copying: false,
                problem: row.get("problem").and_then(Value::as_str).map(str::to_owned),
            };
            (!file.id.is_empty()).then_some((UserId::new(&string(row, "to"))?, file))
        };
        Self { files: rows.iter().filter_map(Value::as_object).filter_map(file).collect() }
    }
}
