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

/// What an agent whose user talks with it is told about work that takes long: while its own turn
/// runs, its user has nobody to talk to.
const KEEP_FREE: &str = "Keep yourself free to answer: while your turn runs, the user cannot get a \
    word from you. NEVER run a build, a test suite, a long scan or any other command that may take \
    more than about 5 seconds in your own turn, and never wait, sleep or poll for one. ALWAYS hand \
    it off, to a helper (`pod-sub-agent`, skill pod-sub-agents) or to a durable background job that \
    wakes you when it ends (skill pod-background-jobs), together with what is to happen after it, \
    and end your turn at once with one or two plain sentences on what is under way: no error text, \
    and nothing about how or where it runs. Quick reads, small edits and quick commands you do \
    yourself. When the user writes while such work runs, answer from what you know; if they change \
    their mind about it, stop it before you do anything else. When it ends, do what is left and \
    tell the user how it went.";

/// It repeats what to hand off and to whom: a line that only said to keep free was passed over by
/// agents that ran the long command themselves (measured on 30 Dec 2026, `evals/prompt_headers`).
const VIEW_HOLDS: &str = "Conversation view, as before: only your final reply, and the first \
    thing you say after a message the user sends mid-turn, reach them; for anything else use \
    `pod-admin tell-user`. Still NEVER run a build, a test suite, a long scan or anything else \
    that may take more than about 5 seconds in your own turn: ALWAYS hand it to a helper \
    (`pod-sub-agent`) or a durable background job, and end your turn.";

const VIEW_LEFT: &str = "The user now reads this chat in full, your work included. What you were \
    told earlier about Conversation view or Casual conversation mode no longer holds.";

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
            Self::Casual => [
                "Casual conversation mode: lead with the direct answer in plain, warm \
                colleague language—never use internal runtime, tool, or session jargon. Strict \
                brevity: when the user asks for short replies or gives a word or length limit, \
                stay comfortably under the limit by cutting preamble and filler. Strict empirical \
                grounding: only state exact code changes, observed failures, and test cases \
                actually executed; never claim a fix prevents a broader symptom, workflow, or \
                failure mode that does not exist in the codebase or was not directly exercised by \
                your tests. Direct delivery: when asked for a plan, quote, or summary, write the \
                concrete content directly in your reply rather than only promising it. Operational \
                plans: explicitly state whether any rollback target is verified healthy; never \
                assume an unverified rollback target is safe.",
                KEEP_FREE,
            ]
            .join("\n\n"),
            Self::Conversation => {
                let session = if session.is_empty() {
                    "<your session>"
                } else {
                    session
                };
                format!(
                    "Conversation view: the user reads this chat in Conversation view. Your final reply reaches them, and so does the first thing you say after a message they send while you work: answer them there. Other text you write in between, and your tool work, does not. To tell them something mid-turn, run `pod-admin tell-user --from {session} --text '...'`.\n\n{KEEP_FREE}"
                )
            }
        }
    }

    /// What a turn is told of the view when the tool's session was last told of `told`: the
    /// whole [`Self::reminder`] once, then a line that it still holds. A session told of a view
    /// the user has left is told once that it no longer holds.
    pub fn reminder_after(self, told: Option<Self>, session: &str) -> String {
        match (self, told) {
            (Self::Session, Some(Self::Conversation | Self::Casual)) => VIEW_LEFT.to_owned(),
            (Self::Conversation, Some(Self::Conversation)) => VIEW_HOLDS.to_owned(),
            (Self::Casual, Some(Self::Casual)) => String::new(),
            _ => self.reminder(session),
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

/// A prompt with `more` in its reminder, whether it has one already or not.
pub fn with_more_reminder(text: &str, more: &str) -> String {
    match text
        .strip_prefix(OPEN)
        .and_then(|rest| rest.strip_prefix('\n'))
    {
        Some(rest) => format!("{OPEN}\n{more}\n\n{rest}"),
        None => prompt_with_reminder(text, more),
    }
}

/// A text that did not come from this Host, as it may stand in a reminder: it cannot end it.
pub fn quoted_in_reminder(text: &str) -> String {
    text.replace(OPEN, "(team context)")
        .replace(CLOSE, "(end of team context)")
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
