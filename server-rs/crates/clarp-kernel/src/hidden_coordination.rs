//! The user's coordination policy, separate from a turn's recorded audience.

use serde::Serialize;

use crate::python;

pub const GLOBAL_KEY: &str = "coordination.visibility";
pub const ROSTER_KIND: &str = "coordination-changed";
pub const GLOBAL_ERROR: &str = "coordination_visibility must be one of: show, hide";
pub const CHAT_ERROR: &str = "visibility must be one of: show, hide, default";
pub const MODE_ERROR: &str = "coordination must be auto, hide or show";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Show,
    #[default]
    Hide,
}

impl Visibility {
    pub fn read(raw: &str) -> Option<Self> {
        match python::strip(raw).to_lowercase().as_str() {
            "show" => Some(Self::Show),
            "hide" => Some(Self::Hide),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Hide => "hide",
        }
    }
}

pub fn chat_choice(raw: &str) -> Result<Option<Visibility>, &'static str> {
    if python::strip(raw).eq_ignore_ascii_case("default") {
        Ok(None)
    } else {
        Visibility::read(raw).map(Some).ok_or(CHAT_ERROR)
    }
}

pub fn chat_key(agent_id: &str) -> String {
    format!("coordination.chat.{agent_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Request(Visibility),
}

impl Mode {
    pub fn parse(raw: &str) -> Result<Option<Self>, &'static str> {
        match python::strip(raw).to_lowercase().as_str() {
            "" => Ok(None),
            "auto" => Ok(Some(Self::Auto)),
            "hide" => Ok(Some(Self::Request(Visibility::Hide))),
            "show" => Ok(Some(Self::Request(Visibility::Show))),
            _ => Err(MODE_ERROR),
        }
    }

    pub fn policy(self, global: Visibility, chat: Option<Visibility>) -> Policy {
        self.policy_over((global, "global"), chat)
    }

    /// The same, where what holds without a choice of the chat's own is `default`, named by
    /// its source: the Host's choice (`global`), or a helper's own chat (`helper`).
    pub fn policy_over(
        self,
        default: (Visibility, &'static str),
        chat: Option<Visibility>,
    ) -> Policy {
        let (visibility, source) = match (self, chat) {
            (Self::Request(visibility), _) => (visibility, "request"),
            (_, Some(visibility)) => (visibility, "chat"),
            _ => default,
        };
        Policy {
            hidden: visibility == Visibility::Hide,
            source,
            visibility,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy {
    pub hidden: bool,
    pub source: &'static str,
    pub visibility: Visibility,
}

impl Policy {
    pub fn replaces(self, read: &str) -> bool {
        let read = python::strip(read);
        !read.is_empty() && !read.eq_ignore_ascii_case(self.visibility.word())
    }
}

/// Who a turn answers. `senders`: who sent the messages it began with, one for each; empty
/// where a sender has no name.
fn answered(senders: &[&str]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in senders.iter().filter(|name| !name.is_empty()) {
        if !names.contains(name) {
            names.push(name);
        }
    }
    let answers = if senders.len() > 1 {
        "messages from other agents"
    } else {
        "a message from another agent"
    };
    if names.is_empty() {
        answers.to_owned()
    } else {
        format!("{answers} ({})", names.join(", "))
    }
}

/// What a hidden turn is told the first time in a tool's session.
pub fn reminder(session: &str, senders: &[&str]) -> String {
    let answers = answered(senders);
    format!(
        "Coordination: this turn answers {answers}. The user has \
         chosen not to see such turns in this chat, so nothing you write in it, your final \
         reply included, reaches the user. To tell the user something, run \
         `pod-admin tell-user --from {session} --text '...'`: it appears in this chat \
         and notifies the user. Decision cards and artifacts are shown as always."
    )
}

/// The same for a session that was told [`reminder`] already: which turn it is, and no more.
pub fn reminder_again(senders: &[&str]) -> String {
    let answers = answered(senders);
    format!(
        "Coordination, as before: this turn answers {answers}. The user sees nothing you write \
         in it; what they must know, tell them with `pod-admin tell-user`."
    )
}

/// What a message of the user's read into such a turn is told with: the turn began with
/// [`reminder`], which no longer holds from that message on. A note that answers the user gives
/// the rest of the turn back to the agents (rule FU), so the agent is told that too.
pub fn joined(session: &str) -> String {
    format!(
        "The user wrote the message below into this turn, so the coordination note this turn \
         began with no longer holds: what you write from here on, your final reply included, is \
         shown to the user in this chat. Answer them in your reply, as in any turn of theirs, \
         not with `pod-admin tell-user --from {session}`, and write nothing there that is meant \
         for another agent or for yourself. If you do run `tell-user`, what you write after it \
         is hidden again until the user's next message."
    )
}

/// The words shown while an agent works on a coordination turn its chat hides.
pub fn working_headline(name: Option<&str>) -> String {
    let partner = name
        .filter(|name| !name.is_empty())
        .unwrap_or("another agent");
    format!("Working with {partner}")
}

pub fn veil_activity(activity: &mut serde_json::Value, headline: &str) {
    use serde_json::{Value, json};

    if !headline.is_empty()
        && let Some(row) = activity.as_object_mut()
    {
        row.insert("tool".into(), json!(""));
        if row.get("phase").and_then(Value::as_str) != Some("account_recovery") {
            row.insert("action".into(), json!("working"));
            row.insert("summary".into(), json!(headline));
        }
        row.insert("file_path".into(), json!(""));
        row.insert("call_id".into(), Value::Null);
    }
}

pub fn veil_live(activity: &mut serde_json::Value, headline: &str) {
    use serde_json::{Value, json};

    if !headline.is_empty()
        && let Some(row) = activity.as_object_mut()
    {
        row.insert("headline".into(), json!(headline));
        row.insert("tool".into(), Value::Null);
    }
}

pub fn veil_detail(detail: &mut serde_json::Value, headline: &str) {
    if !headline.is_empty()
        && let Some(row) = detail.as_object_mut()
    {
        row.retain(|key, _| matches!(key.as_str(), "trace_id" | "phase" | "account_recovery"));
        row.insert("summary".into(), serde_json::json!(headline));
    }
}
