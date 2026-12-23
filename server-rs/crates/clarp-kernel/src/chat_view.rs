//! The two client projections of a chat (issue 702).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Conversation,
    Casual,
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
            Self::Conversation => "conversation",
            Self::Casual => "casual",
            Self::Session => "session",
        }
    }

    pub fn reminder(self, session: &str) -> String {
        match self {
            Self::Session => String::new(),
            Self::Casual => "Casual conversation mode: lead with the direct answer in plain, warm \
                colleague language—never use internal runtime, tool, or session jargon. Strict \
                brevity: when the user asks for short replies or gives a word or length limit, \
                stay comfortably under the limit by cutting preamble and filler. Strict empirical \
                grounding: only state exact code changes, observed failures, and test cases \
                actually executed; never claim a fix prevents a broader symptom, workflow, or \
                failure mode that does not exist in the codebase or was not directly exercised by \
                your tests. Direct delivery: when asked for a plan, quote, or summary, write the \
                concrete content directly in your reply rather than only promising it. Operational \
                plans: explicitly state whether any rollback target is verified healthy; never \
                assume an unverified rollback target is safe."
                .to_owned(),
            Self::Conversation => {
                let session = if session.is_empty() {
                    "<your session>"
                } else {
                    session
                };
                format!(
                    "Conversation view: the user reads this chat in Conversation view. Your final reply reaches them, and so does the first thing you say after a message they send while you work: answer them there. Other text you write in between, and your tool work, does not. To tell them something mid-turn, run `pod-admin tell-user --from {session} --text '...'`."
                )
            }
        }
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
