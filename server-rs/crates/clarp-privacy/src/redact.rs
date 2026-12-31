//! JSON and SSE frame redaction engine for withheld bound agents.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::access::{AgentPrivacy, Reader, may_prompt, may_read};

/// Fields carried by `transcript-updated` (`events_rows`) that are stripped completely
/// from a withheld agent's event rather than blanked in place.
pub const CARRIED: [&str; 4] = ["rows", "rows_latest", "rows_coordination", "hidden_after"];

/// Which organization a withheld agent works for, and what it shares there: which organizations
/// the owner belongs to is not for the agents of another.
const ORGANIZATION: [&str; 3] = ["org_id", "org_sync", "org_name"];

/// Keys that identify which agent an object belongs to.
pub const WHOSE: &[&str] = &[
    "session",
    "agent_id",
    "agent_session",
    "source_agent_id",
    "source_session",
    "sender_agent_id",
    "sender_session",
    "requester_agent_id",
    "requested_session",
    "target_agent_id",
    "target_session",
    "delegate_agent_id",
    "delegate_session",
    "principal_agent_id",
    "principal_session",
    "owner_agent_id",
    "owner_session",
    "answer_session",
    "reply_to_agent_id",
    "reply_to_session",
    "actor_agent_id",
    "actor_session",
    "helper_session",
];

/// Keys that carry an agent's name (preserved when matching a known agent name).
pub const NAME_KEYS: &[&str] = &[
    "name",
    "persona",
    "agent_name",
    "display_name",
    "sender_name",
];

/// Keys whose short token values are metadata rather than agent words.
pub fn kept_key(key: &str) -> bool {
    matches!(
        key,
        "session"
            | "agent_session"
            | "parent"
            | "parent_session"
            | "type"
            | "kind"
            | "state"
            | "status"
            | "op"
            | "event"
            | "role"
            | "backend"
            | "model"
            | "effort"
            | "origin"
            | "view"
            | "audience"
            | "codex_provider"
            | "agy_provider"
            | "voice_id"
            | "coordination_visibility"
            | "helper_state"
            | "chat_view"
    )
}

/// Whether `text` is a short single token (<= 64 bytes, no whitespace).
pub fn is_token(text: &str) -> bool {
    text.len() <= 64 && !text.chars().any(char::is_whitespace)
}

/// Set of agents whose words a reader may not see, plus known agent names kept visible.
#[derive(Debug, Default, Clone)]
pub struct Withheld {
    /// Withheld agents by both `agent_id` and `session`.
    agents: HashSet<String>,
    /// Those of them on the other side of the line between organizations.
    across_orgs: HashSet<String>,
    /// Known agent personas and sessions (preserved under `NAME_KEYS`).
    names: Arc<HashSet<String>>,
}

/// The personas and sessions of `agents`: what a [`Withheld`] among them keeps visible. The same
/// for every reader.
pub fn names_of<'a>(agents: impl IntoIterator<Item = AgentPrivacy<'a>>) -> HashSet<String> {
    let mut names = HashSet::new();
    for agent in agents {
        for name in [agent.persona, agent.session] {
            if !names.contains(name) {
                names.insert(name.to_string());
            }
        }
    }
    names
}

impl Withheld {
    /// Computes which agents among `agents` are withheld from `reader`.
    /// Returns `None` when the reader may read every agent.
    pub fn among<'a>(
        agents: impl IntoIterator<Item = AgentPrivacy<'a>>,
        reader: &Reader,
    ) -> Option<Self> {
        let agents: Vec<_> = agents.into_iter().collect();
        Self::among_named(agents.iter().copied(), reader, || {
            Arc::new(names_of(agents.iter().copied()))
        })
    }

    /// As [`Self::among`], for a caller that keeps the [`names_of`] the same agents: they are
    /// asked for only where something is withheld.
    pub fn among_named<'a>(
        agents: impl IntoIterator<Item = AgentPrivacy<'a>>,
        reader: &Reader,
        names: impl FnOnce() -> Arc<HashSet<String>>,
    ) -> Option<Self> {
        let mut withheld = HashSet::new();
        let mut across_orgs = HashSet::new();
        for agent in agents {
            if may_read(reader, &agent) {
                continue;
            }
            for name in [agent.agent_id, agent.session] {
                withheld.insert(name.to_string());
                if !may_prompt(reader, &agent) {
                    across_orgs.insert(name.to_string());
                }
            }
        }
        withheld.remove("");
        (!withheld.is_empty()).then(|| Self {
            agents: withheld,
            across_orgs,
            names: names(),
        })
    }

    /// Whether this agent (by id or session) is withheld.
    pub fn has(&self, agent: &str) -> bool {
        !agent.is_empty() && self.agents.contains(agent)
    }

    /// Whether this agent (by id or session) is withheld because it does not work for the same
    /// organization as the reader.
    pub fn across_orgs(&self, agent: &str) -> bool {
        !agent.is_empty() && self.across_orgs.contains(agent)
    }

    /// Blanks the words of every object in `value` belonging to a withheld agent.
    /// Returns `true` if any object was redacted.
    pub fn walk(&self, value: &mut Value) -> bool {
        match value {
            Value::Object(fields) => {
                if self.names_one(fields) {
                    *value = self.blanked(fields);
                    return true;
                }
                // A readable branch can point to a source whose individual
                // message IDs this reader must not learn.
                let mut changed = fields
                    .get("branch_from")
                    .and_then(Value::as_object)
                    .is_some_and(|origin| self.names_one(origin));
                if changed {
                    fields.remove("branch_from");
                }
                for child in fields.values_mut() {
                    changed |= self.walk(child);
                }
                changed
            }
            Value::Array(items) => {
                let mut changed = false;
                for item in items {
                    changed |= self.walk(item);
                }
                changed
            }
            _ => false,
        }
    }

    fn names_one(&self, fields: &Map<String, Value>) -> bool {
        WHOSE
            .iter()
            .filter_map(|key| fields.get(*key).and_then(Value::as_str))
            .any(|agent| self.has(agent))
    }

    fn blanked(&self, fields: &Map<String, Value>) -> Value {
        let mut kept = Map::new();
        let native = fields.get("type").and_then(Value::as_str) == Some("native_ui");
        for (key, value) in fields {
            // The template, sample and data contain arbitrary user keys and
            // readings, including numbers and strings that look like IDs.
            if native
                && matches!(
                    key.as_str(),
                    "payload"
                        | "spec"
                        | "desktop_layout"
                        | "definition"
                        | "data"
                        | "type_id"
                        | "portable_digest"
                        | "source"
                        | "desktop_only"
                        | "has_command"
                        | "has_action_command"
                        | "refresh_interval_sec"
                )
            {
                continue;
            }
            // Where the user is in it is about the withheld artifact too.
            if key == "branch_from"
                || key == "playback_progress"
                || CARRIED.contains(&key.as_str())
                || ORGANIZATION.contains(&key.as_str())
            {
                continue;
            }
            kept.insert(key.clone(), self.blank(key, value));
        }
        kept.insert("words_withheld".to_string(), Value::Bool(true));
        Value::Object(kept)
    }

    fn blank(&self, key: &str, value: &Value) -> Value {
        if matches!(key, "last_message_preview" | "preview_parts") {
            return Value::Null;
        }
        if key == "pending_decision_ids" {
            return Value::Array(Vec::new());
        }
        if key == "pending_decision_count" {
            return Value::from(0);
        }
        match value {
            Value::String(text) if self.keeps(key, text) => value.clone(),
            Value::String(_) => Value::String(String::new()),
            Value::Array(items)
                if items.iter().all(Value::is_string)
                    && !kept_key(key)
                    && !key.ends_with("_ids") =>
            {
                Value::Array(Vec::new())
            }
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.blank(key, item)).collect())
            }
            Value::Object(fields) => {
                let mut kept = Map::new();
                for (inner, value) in fields {
                    kept.insert(inner.clone(), self.blank(inner, value));
                }
                Value::Object(kept)
            }
            other => other.clone(),
        }
    }

    fn keeps(&self, key: &str, text: &str) -> bool {
        if NAME_KEYS.contains(&key) {
            return self.names.contains(text);
        }
        if key == "reference_id" {
            return false;
        }
        if key.ends_with("_id") || key.ends_with("_ids") || key.ends_with("_url") {
            return true;
        }
        if key.ends_with("_at") || key.ends_with("_ms") || key == "timestamp" || key == "ts" {
            return true;
        }
        let named = key.ends_with("session") || key.ends_with("state") || key.ends_with("status");
        (kept_key(key) || named) && is_token(text)
    }

    /// Redacts every SSE `data:` JSON event of a withheld agent inside `frame`.
    pub fn frame(&self, frame: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(frame) else {
            return frame.to_vec();
        };
        let mut out = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let (body, end) = match line.strip_suffix('\n') {
                Some(body) => (body, "\n"),
                None => (line, ""),
            };
            let Some(data) = body.strip_prefix("data:") else {
                out.push_str(line);
                continue;
            };
            let data = data.strip_prefix(' ').unwrap_or(data);
            let mut event = serde_json::from_str::<Value>(data).unwrap_or(Value::Null);
            if self.walk(&mut event) {
                out.push_str("data: ");
                out.push_str(&event.to_string());
                out.push_str(end);
            } else {
                out.push_str(line);
            }
        }
        out.into_bytes()
    }

    /// Redacts JSON printed on stdout by an agent tool, returning `Some(pretty_json_with_newline)`
    /// when any withheld agent content was blanked.
    pub fn blank_json_stdout(&self, stdout: &str) -> Option<String> {
        let mut printed = serde_json::from_str::<Value>(stdout.trim()).ok()?;
        if !self.walk(&mut printed) {
            return None;
        }
        let shown = serde_json::to_string_pretty(&printed).unwrap_or_default();
        Some(format!("{shown}\n"))
    }
}
