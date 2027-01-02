//! Rows that are ready when they come: a chat that is not on a Host.

use crate::protocol::Message;

use super::{Conversation, LoadKind, Role, Signal, now_iso};

impl Conversation {
    /// Takes rows of a chat between people. They have numbers like a Host's
    /// rows and go where those would. `more` says whether there are older ones.
    pub fn apply_messages(&mut self, rows: Vec<Message>, kind: LoadKind, more: bool) {
        self.emit(Signal::BatchStarted);
        let latest = rows.iter().map(|row| row.revision).max().unwrap_or(0);
        match kind {
            LoadKind::Replace => {
                self.latest_revision = 0;
                self.replace_rows(rows, true);
            }
            LoadKind::Older => self.prepend_rows(rows),
            LoadKind::Tail | LoadKind::Delta => self.merge_rows(rows),
        }
        if latest > self.latest_revision {
            self.latest_revision = latest;
            self.emit(Signal::LatestRevisionChanged);
        }
        if self.has_more != more {
            self.has_more = more;
            self.emit(Signal::HasMoreChanged);
        }
        self.emit(Signal::BatchFinished);
    }

    /// Shows a message of one's own that was written at `at`, now or before
    /// the app was closed, and has not arrived.
    pub fn add_waiting(&mut self, client_message_id: &str, text: &str, at: &str) {
        self.show_waiting(client_message_id, text, at, false);
    }

    fn show_waiting(&mut self, client_message_id: &str, text: &str, at: &str, agent: bool) {
        let message = Message {
            id: format!("u-{client_message_id}"),
            role: "user".into(),
            text: text.to_owned(),
            display_text: text.to_owned(),
            timestamp: at.to_owned(),
            pending: true,
            sent_here: true,
            sent_for_agent: agent,
            ..Message::default()
        };
        let at = self.messages.len();
        self.insert(at, vec![message]);
        self.emit(Signal::CountChanged);
        self.emit(Signal::RowsAppended { from_current_user: true });
    }

    /// Somebody else wrote a message that waits.
    pub fn say_who_wrote(&mut self, client_message_id: &str, sender: String) {
        let Some(row) = self.index_of(&format!("u-{client_message_id}")) else { return };
        let message = Message { sender_name: sender, ..self.messages[row].clone() };
        self.update(row, message, vec![Role::SenderName]);
    }

    pub fn add_optimistic(&mut self, client_message_id: &str, text: &str) {
        self.add_optimistic_for(client_message_id, text, false);
    }

    /// The same, and whether an agent has this app send it.
    pub fn add_optimistic_for(&mut self, client_message_id: &str, text: &str, agent: bool) {
        self.show_waiting(client_message_id, text, &now_iso(), agent);
    }

    /// Whether an agent had this app send the message of that row.
    pub fn was_sent_for_agent(&self, message_id: &str) -> bool {
        self.index_of(message_id).is_some_and(|row| self.messages[row].sent_for_agent)
    }

    /// Takes a row away that another one stands for.
    pub fn forget_row(&mut self, id: &str) {
        if let Some(row) = self.index_of(id) {
            self.remove(row);
            self.emit(Signal::CountChanged);
        }
    }
}
