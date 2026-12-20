//! The client projections of a chat (issue 702).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Casual,
    Conversation,
    #[default]
    Session,
}

impl View {
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = crate::python::strip(value);
        if trimmed.eq_ignore_ascii_case("conversation") {
            Some(Self::Conversation)
        } else if trimmed.eq_ignore_ascii_case("casual") {
            Some(Self::Casual)
        } else if trimmed.eq_ignore_ascii_case("session") {
            Some(Self::Session)
        } else {
            None
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::Conversation => "conversation",
            Self::Session => "session",
        }
    }

    pub fn reminder(self, session: &str) -> String {
        if self == Self::Casual {
            return "The user is texting. Their request has already been acknowledged. Do the work. Follow corrections immediately. Send a short pod-admin tell-user update only for a meaningful discovery or a blocker needing their input. Give the verified outcome in your final reply, in their language. Be conversational, with bullets and detail when helpful. Never narrate machinery, tool traces, availability or internal handoffs.".into();
        }
        if self != Self::Conversation {
            return String::new();
        }
        let session = if session.is_empty() {
            "<your session>"
        } else {
            session
        };
        format!(
            "Conversation view: the user reads this chat in Conversation view. Your final reply reaches them; text you write in between, and your tool work, does not. To tell them something mid-turn, run `pod-admin tell-user --from {session} --text '...'`."
        )
    }
}

pub fn setting_key(agent: &str) -> String {
    format!("chat_view.{agent}")
}

/// Rows received from another Host may predate the anchor count.
pub fn imported_is_conversation(row: &Value) -> bool {
    let role = row["role"].as_str().unwrap_or_default();
    let origin = row["origin"].as_str().filter(|word| !word.is_empty());
    if role == "user" {
        return matches!(origin, None | Some("user" | "oracle"))
            && !row["id"]
                .as_str()
                .is_some_and(crate::artifacts::forms::is_answer_row);
    }
    row["kind"] == "note"
        || origin == Some("system")
        || (role == "assistant"
            && (!row["session_rows"].is_null()
                || (row["trace_id"].as_str().unwrap_or_default().is_empty()
                    && row["phase"] == "final"
                    && row["tool_name"].as_str().unwrap_or_default().is_empty())))
}

const OPEN: &str = "--- Clarp team context ---";
const CLOSE: &str = "--- End Clarp team context ---";

/// Frames the reminder in the provider prompt, outside the visible chat.
pub fn prompt_with_reminder(text: &str, reminder: &str) -> String {
    if reminder.is_empty() {
        return text.to_owned();
    }
    format!("{OPEN}\n{reminder}\n{CLOSE}\n\n{text}")
}

/// Provider-only context may appear in a tool's native history. It never belongs in a chat.
pub fn strip_prompt_context(text: &str) -> Option<String> {
    let (prefix, mut tail) = text.split_once(OPEN)?;
    let (_, after) = tail.split_once(CLOSE)?;
    let mut visible = prefix.to_owned();
    tail = after;
    while let Some((before, rest)) = tail.split_once(OPEN) {
        let Some((_, after)) = rest.split_once(CLOSE) else {
            break;
        };
        visible.push_str(before);
        tail = after;
    }
    visible.push_str(tail);
    Some(crate::python::strip(&visible).into())
}

/// Only a direct request from the user can select Cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Answer,
    Cancel,
    Work,
    Steer,
}

#[test]
fn casual_is_explicit_and_does_not_change_existing_reminders() {
    assert_eq!(View::default(), View::Session);
    assert_eq!(View::parse(" Casual "), Some(View::Casual));
    assert_eq!(View::Casual.word(), "casual");
    assert_eq!(View::Session.reminder("oak"), "");
    assert!(
        View::Conversation
            .reminder("oak")
            .starts_with("Conversation view:")
    );
}
