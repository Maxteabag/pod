//! A reply its own agent corrected in place (feature `message_self_edit`,
//! Host contract 314). The row keeps its id, time and place and says the new
//! text; `edited_at_ms` is when it last changed and `edit_history` holds
//! every earlier version, oldest first. The row comes again with a higher
//! revision, like any other changed row.
//!
//! An entry's `edited_at_ms` and `reason` say when and why that version was
//! *replaced*. They describe the version after it, never the entry's own text.

use serde_json::{Value, json};

use crate::json::{self, Object};
use crate::protocol::Message;

/// One earlier version of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageEditEntry {
    pub text: String,
    /// When this version was replaced (epoch ms).
    pub edited_at_ms: Option<i64>,
    /// Why it was replaced; empty when the Host gives no reason.
    pub reason: String,
}

impl MessageEditEntry {
    /// An entry of the wrong shape reads as an empty one. Dropping it would
    /// move every later time and reason onto another version.
    fn from_value(value: &Value) -> Self {
        let Some(entry) = value.as_object() else { return Self::default() };
        Self { text: json::string(entry, "text"), edited_at_ms: edited_at(entry), reason: json::string(entry, "reason") }
    }
}

/// `edited_at_ms` of a row or of an entry; anything but a real time is none.
pub(crate) fn edited_at(object: &Object) -> Option<i64> {
    Some(json::integer(object, "edited_at_ms")).filter(|ms| *ms > 0)
}

pub(crate) fn history(row: &Object) -> Vec<MessageEditEntry> {
    row.get("edit_history").and_then(Value::as_array).into_iter().flatten().map(MessageEditEntry::from_value).collect()
}

/// Puts a row's edit fields back in their wire shape, only what it has.
pub(crate) fn write(message: &Message, row: &mut Object) {
    if let Some(at) = message.edited_at_ms {
        row.insert("edited_at_ms".into(), Value::from(at));
    }
    if !message.edit_history.is_empty() {
        let entries = message.edit_history.iter().map(|e| json!({"text": e.text, "edited_at_ms": e.edited_at_ms, "reason": e.reason})).collect();
        row.insert("edit_history".into(), Value::Array(entries));
    }
}

/// Whether the row is an assistant's reply with earlier versions to show.
pub fn is_edited(message: &Message) -> bool {
    message.role == "assistant" && message.edited_at_ms.is_some() && !message.edit_history.is_empty()
}
