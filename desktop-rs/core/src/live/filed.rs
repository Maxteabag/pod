//! Whether a live turn that is over has anything left to come from `/log`.
//!
//! `/log` is read without the Host's own turns (a check-in, a watcher), and
//! `GET /live` shows the last turn whatever began it. So a reply that has no
//! row in the transcript may be late, or its row may never come. A Host from
//! contract 369 on names the revision that closed a turn (`head_revision`):
//! a transcript read that far has every row the turn left in it. A Host
//! before that had stored them before it said that the turn was over, so a
//! read that began afterwards has them as well. This goes only for a turn
//! that was over when the chat was opened: one that ran here keeps its reply
//! until the next turn. Neither goes by time, or by what a reply says.

use serde_json::Value;

use super::{LiveView, is_terminal, turn_id};
use crate::json::Object;

/// How far the chat's `/log` was read.
#[derive(Debug, Clone, Default)]
pub(super) struct Filed {
    conversation: String,
    revision: i64,
    /// The turn that was over when the newest read began.
    asked_after: String,
    /// The same of the newest read that was answered.
    read_after: String,
    /// This view held the turn before it was over.
    pub(super) ran: bool,
}

/// The id of a turn that is over, else "".
pub(super) fn over(turn: Option<&Object>) -> &str {
    let status = turn.and_then(|t| t.get("status")).and_then(Value::as_str).unwrap_or_default();
    if is_terminal(status) { turn_id(turn) } else { "" }
}

fn closed_at(turn: &Object) -> Option<i64> {
    turn.get("head_revision").and_then(Value::as_i64).filter(|revision| *revision > 0)
}

/// The `/log` row of a reply: a whole message that is not a working detail.
pub fn reply_row(item: &Object) -> Option<&str> {
    let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    let reply = text("kind") == "message" && text("status") == "completed" && text("phase") != "commentary";
    Some(text("row_id")).filter(|id| reply && !id.is_empty())
}

impl LiveView {
    /// A read of the chat's newest `/log` begins.
    pub fn log_asked(&mut self) {
        self.filed.asked_after = over(self.turn.as_ref()).to_owned();
    }

    /// It was answered to its end, and the transcript stands at `revision`
    /// of `conversation`. True where nothing more of the held turn can come
    /// since.
    pub fn log_read(&mut self, conversation: &str, revision: i64) -> bool {
        let was = self.turn.as_ref().is_some_and(|turn| self.is_filed(turn));
        if !self.filed.asked_after.is_empty() {
            self.filed.read_after = std::mem::take(&mut self.filed.asked_after);
        }
        self.filed.conversation = conversation.to_owned();
        self.filed.revision = revision;
        let now = !was && self.turn.as_ref().is_some_and(|turn| self.is_filed(turn));
        self.generation += u64::from(now);
        now
    }

    /// Whether the transcript has every row that `turn` (the held one, or
    /// one it retired) left in it.
    pub fn is_filed(&self, turn: &Object) -> bool {
        let id = over(Some(turn));
        if id.is_empty() || self.conversation.is_empty() || self.filed.conversation != self.conversation {
            return false;
        }
        match closed_at(turn) {
            Some(revision) => self.filed.revision >= revision,
            None => !self.filed.ran && self.filed.read_after == id,
        }
    }

    /// Whether it takes one more read of `/log` to know if the held turn's
    /// reply is still to come. `here`: the transcript has this row.
    pub fn wants_log(&self, here: impl Fn(&str) -> bool) -> bool {
        let Some(turn) = &self.turn else { return false };
        let id = over(Some(turn));
        !id.is_empty()
            && !self.filed.ran
            && closed_at(turn).is_none()
            && self.filed.asked_after != id
            && self.filed.read_after != id
            && self.items.values().filter_map(reply_row).any(|row| !here(row))
    }
}
