//! Saved conversations for one contact. A view change never rotates a chat.
//! A confirmed switch sends the identity read by the picker back to its Host.
use crate::{Change, Engine};
use clarp_core::endpoint::percent_encode_segment;
use clarp_core::json::{self, Object};
use clarp_core::tr;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

// i18n-screen: chat
const READ: &str = "chat-history:";
const WRITE: &str = "switch-history:";

#[derive(Default)]
pub(crate) struct History {
    pub offered: bool,
    chats: HashMap<String, Picker>,
}

#[derive(Debug, Default)]
pub struct Picker {
    server: String,
    agent: String,
    conversation: String,
    tag: String,
    confirmation: Option<(String, u64)>,
    pub active: String,
    pub choices: Vec<(String, String)>,
    pub status: String,
    pub ready: bool,
}

impl Picker {
    fn switching(&self) -> bool {
        self.tag.starts_with(WRITE) || self.confirmation.is_some()
    }
}

fn unconfirmed() -> String {
    // i18n: response uncertain or busy, do not repeat a switch
    tr!("Switch unconfirmed. Reopen the list to check.")
}

fn path(session: &str) -> String {
    format!("/agents/{}/sessions", percent_encode_segment(session))
}

fn title(value: &Value) -> String {
    let name = ["title", "preview"]
        .iter()
        .find_map(|k| value[k].as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let count = value["message_count"].as_u64().unwrap_or(0);
    if name.is_empty() {
        // i18n: history picker, no messages yet
        return tr!("Empty conversation");
    }
    // i18n: history picker, number of messages followed by an excerpt
    tr!("Messages {0}, {1}", count, name)
}

impl Engine {
    pub fn history_offered(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |e, s| e.history_offered(s));
        self.history.offered
            && self.connected
            && self.roster.find(session).is_some_and(|a| {
                !a.agent_id.is_empty() && !a.archived && !a.janitor && a.moved_to.is_empty()
            })
    }

    pub fn saved_chats(&self, session: &str) -> Option<&Picker> {
        on_peer!(self.peer_ref(session), |e, s| e.saved_chats(s));
        let picker = self.history.chats.get(session)?;
        let current = self.roster.find(session)?;
        (picker.server == self.server_id && current.agent_id == picker.agent).then_some(picker)
    }

    pub fn read_saved_chats(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |e, s| e.read_saved_chats(s));
        if !self.history_offered(session)
            || self.saved_chats(session).is_some_and(Picker::switching)
        {
            return;
        }
        let Some(current) = self.roster.find(session) else {
            return;
        };
        let tag = format!("{READ}{}", Uuid::new_v4());
        // Retain other pending mutations, never pages of old titles.
        self.history.chats.retain(|_, p| p.switching());
        self.history.chats.insert(
            session.into(),
            Picker {
                tag: tag.clone(),
                server: self.server_id.clone(),
                agent: current.agent_id.clone(),
                conversation: current.conversation_id.clone(),
                // i18n: loading the active agent's list of conversations
                status: tr!("Loading conversations…"),
                ..Picker::default()
            },
        );
        self.api.get(&tag, &path(session), &[]);
        self.changes.push(Change::Composer(session.into()));
    }

    /// Empty choice creates a new conversation on the same agent. The UI
    /// confirms either action before calling this method.
    pub fn switch_chat(&mut self, session: &str, choice: &str) -> bool {
        on_peer!(self.peer_mut(session), |e, s| e.switch_chat(s, choice));
        if !self.history_offered(session) {
            return false;
        }
        let Some(current) = self.roster.find(session) else {
            return false;
        };
        let Some(picker) = self.history.chats.get_mut(session) else {
            return false;
        };
        if !picker.ready
            || picker.server != self.server_id
            || current.agent_id != picker.agent
            || (!current.conversation_id.is_empty()
                && current.conversation_id != picker.conversation)
            || picker.conversation.is_empty()
            || current.busy
            || current.queued_turn_count > 0
            || (!choice.is_empty() && !picker.choices.iter().any(|(id, _)| id == choice))
        {
            return false;
        }
        let mut body = json!({"expected_agent_id":picker.agent,"expected_conversation_id":picker.conversation});
        let url = if choice.is_empty() {
            body["mode"] = json!("fresh");
            format!("{}/new", path(session))
        } else {
            format!(
                "{}/{}/restore",
                path(session),
                percent_encode_segment(choice)
            )
        };
        picker.ready = false;
        picker.choices.clear();
        picker.tag = format!("{WRITE}{}", Uuid::new_v4());
        // i18n: the computer is saving the current chat before switching
        picker.status = tr!("Switching conversations…");
        self.api.post_json(&picker.tag, &url, body, None);
        self.changes.push(Change::Composer(session.into()));
        true
    }

    pub(crate) fn history_reply(&mut self, tag: &str, object: Option<&Object>) -> bool {
        if !tag.starts_with(READ) && !tag.starts_with(WRITE) {
            return false;
        }
        let Some((session, picker)) = self.history.chats.iter_mut().find(|(_, p)| p.tag == tag)
        else {
            return true;
        };
        picker.tag.clear();
        let session = session.to_owned();
        self.changes.push(Change::Composer(session.clone()));
        if picker.server != self.server_id
            || self
                .roster
                .find(&session)
                .is_none_or(|a| a.agent_id != picker.agent)
        {
            self.history.chats.remove(&session);
            return true;
        }
        if tag.starts_with(WRITE) {
            picker.confirmation = object
                .filter(|o| json::boolean(o, "ok"))
                .map(|o| json::string(o, "conversation_id"))
                .filter(|id| !id.is_empty() && *id != picker.conversation)
                .map(|id| (id, self.snapshot_generation));
            if picker.confirmation.is_none() {
                picker.status = unconfirmed();
            }
            picker.active.clear();
            self.force_snapshot();
            return true;
        }
        // i18n: the computer did not return a matching history
        picker.status = tr!("Could not load this agent’s conversations.");
        let Some(object) = object else { return true };
        let Some(active) = object.get("active") else {
            return true;
        };
        let Some(id) = active["conversation_id"].as_str().filter(|s| !s.is_empty()) else {
            return true;
        };
        let Some(items) = object.get("sessions").and_then(Value::as_array) else {
            return true;
        };
        if json::string(object, "agent_id") != picker.agent
            || json::string(object, "session") != session
            || (!picker.conversation.is_empty() && picker.conversation != id)
            || self
                .roster
                .find(&session)
                .is_none_or(|row| row.conversation_id != id)
        {
            return true;
        }
        picker.conversation = id.into();
        picker.active = title(active);
        picker.choices = items
            .iter()
            .filter_map(|item| {
                let id = item["history_id"].as_str()?.strip_prefix("hist-")?;
                (!id.is_empty()
                    && id.len() <= 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
                .then(|| (format!("hist-{id}"), title(item)))
            })
            .collect();
        picker.status.clear();
        picker.ready = true;
        true
    }

    /// A switch can race another device or a delayed snapshot. Only a
    /// subsequent roster read can confirm the chat that is active now.
    pub(crate) fn confirm_switches(&mut self, generation: u64, failed: bool) {
        let mut reload = Vec::new();
        for (session, picker) in &mut self.history.chats {
            let Some((expected, sent)) = &picker.confirmation else {
                continue;
            };
            if !failed && generation <= *sent {
                continue;
            }
            let confirmed = !failed
                && picker.server == self.server_id
                && self.roster.find(session).is_some_and(|row| {
                    !row.archived
                        && row.moved_to.is_empty()
                        && row.agent_id == picker.agent
                        && row.conversation_id == *expected
                });
            if confirmed {
                // i18n: saved chat picker, the same agent now has the chosen conversation
                picker.status = tr!("Conversation switched.");
                reload.push(session.clone());
            } else {
                picker.status = unconfirmed();
            }
            picker.confirmation = None;
            self.changes.push(Change::Composer(session.clone()));
        }
        for session in reload {
            self.request_tail(&session, true);
        }
    }
}
