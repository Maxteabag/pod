//! Whether a live turn that is over has anything left to come from `/log`.
//!
//! `/log` is read without the Host's own turns (a check-in, a watcher), and
//! `GET /live` shows the last turn whatever began it. So a reply that has no
//! row in the transcript may be late, or its row may never come. The Host
//! names the revision that closed a turn (`head_revision`, contract 369): a
//! transcript read that far has every row the turn left in it. Nothing else
//! tells the two apart, neither time nor what a reply says: where no revision
//! is named, the reply stays until the next turn.

use serde_json::Value;

use super::{LiveView, is_terminal};
use crate::json::Object;

/// How far the chat's `/log` was read.
#[derive(Debug, Clone, Default)]
pub(super) struct Filed {
    conversation: String,
    revision: i64,
}

/// The `/log` row of a reply: a whole message that is not a working detail.
pub fn reply_row(item: &Object) -> Option<&str> {
    let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    let reply = text("kind") == "message" && text("status") == "completed" && text("phase") != "commentary";
    Some(text("row_id")).filter(|id| reply && !id.is_empty())
}

impl LiveView {
    /// The transcript was read to its end, and stands at `revision` of
    /// `conversation`. True where nothing more of the held turn can come
    /// since.
    pub fn log_read(&mut self, conversation: &str, revision: i64) -> bool {
        let was = self.turn.as_ref().is_some_and(|turn| self.is_filed(turn));
        self.filed = Filed { conversation: conversation.to_owned(), revision };
        let now = !was && self.turn.as_ref().is_some_and(|turn| self.is_filed(turn));
        self.generation += u64::from(now);
        now
    }

    /// Whether the transcript has every row that `turn` (the held one, or
    /// one it retired) left in it.
    pub fn is_filed(&self, turn: &Object) -> bool {
        let over = is_terminal(turn.get("status").and_then(Value::as_str).unwrap_or_default());
        let closed = turn.get("head_revision").and_then(Value::as_i64).filter(|revision| *revision > 0);
        let same = !self.conversation.is_empty() && self.filed.conversation == self.conversation;
        over && same && closed.is_some_and(|revision| self.filed.revision >= revision)
    }
}
