//! Notifications per event (Host feature `notification_events`): the
//! Host's settings (which events alert, globally and per contact), read on
//! connect and kept live from `notification-settings-changed`; which
//! `user-notification` becomes a desktop popup; marking a chat read from a
//! popup (`POST /chat-read`); and answering a question from its buttons. On
//! a Host with `decision_undo` that answer is held a few seconds and the
//! popup offers Undo (`POST /decisions/{id}/undo`), which brings the
//! question back. A question answered elsewhere closes its popup: its card
//! is read again on `artifact-updated`, as Updates reads it.
//! A Host without the feature keeps the old rule: a reply in a chat that
//! is not the selected one pops up.

use clarp_core::json::{self, Object};
use clarp_core::notify_events::{self, Choice, Incoming, Preset, Recent, Settings};
use serde_json::{Value, json};

use crate::{Change, Engine};
use clarp_core::notify_events::{AlertOrder, ReadTarget};
use std::collections::HashMap;

mod cursors;
mod reconnect;
mod pending;
mod decisions;
mod routes;
pub use routes::ClickState;

const SETTINGS_TAG: &str = "notification-settings";
const UNDO_TAG: &str = "notify-undo:";
/// The Host feature that holds an answer so it can be taken back.
const UNDO_FEATURE: &str = "decision_undo";
/// How long an answer from a popup waits for Undo (as long as a popup shows).
const UNDO_MS: u64 = 8_000;
/// `response_type` of the popup that says what was answered: its one
/// answer button is Undo.
pub const ANSWERED: &str = "answered";
const UNDO: &str = "undo";
/// The questions kept to show again after an Undo.
const QUESTIONS_KEPT: usize = 32;
const SETTINGS_PATH: &str = "/notification-settings";

#[derive(PartialEq, Eq, Hash)]
struct UnreadSource {
    host: String,
    agent_id: String,
    decision: String,
    epoch: Option<String>,
}

// Keep the legacy tuples for unscoped Hosts. An added owner must never
// turn into a wildcard when an older desktop reads the same cache.
fn with_owner(mut row: Value, owner: &str) -> Value {
    if !owner.is_empty()
        && let Some(parts) = row.as_array_mut()
    {
        parts.push(json!(owner));
    }
    row
}

fn split_owner(mut row: Value, legacy_len: usize) -> Option<(String, Value)> {
    let fields = row.as_array_mut()?;
    let owner = match fields.len() {
        n if n == legacy_len => String::new(),
        n if n == legacy_len + 1 => fields.pop()?.as_str()?.to_owned(),
        _ => return None,
    };
    Some((owner, row))
}

#[derive(Default)]
pub(crate) struct Notifications {
    cursors: cursors::Book,
    routes: routes::Routes,
    generation: u64,
    refresh: Option<u64>,
    probing: bool,
    attempts: u32,
    action_targets: bool,
    storage_host: String,
    // One high-water mark per Host, session, process generation and owner.
    boundaries: HashMap<(String, String, String, String), (u64, u64)>,
    // Unread contributors per chat. Keep only the maximum within each
    // Host/decision/generation; unordered alerts survive chat reads.
    unread: HashMap<String, HashMap<UnreadSource, Option<(u64, u64)>>>,
    /// The Host lists `notification_events`.
    offered: bool,
    /// Its settings document, once read.
    settings: Option<Settings>,
    /// The last notification ids that popped up (or were dropped).
    recent: Recent,
    // Session and decision, separately from the per-chat reply counter.
    decisions: decisions::Notices,
    pending: std::collections::VecDeque<pending::Pending>,
    /// The Host lists `decision_undo`.
    undo: bool,
    /// Questions that popped up, newest last, to show again after Undo.
    questions: Vec<Popup>,
    /// Only the currently displayed question may be replaced by Undo
    /// feedback. Replies and new questions retire that permission.
    last_question: HashMap<String, String>,
    /// Failed turns that popped up, newest last, for their button.
    failures: Vec<Popup>,
    /// Answers sent from a popup, by decision id: the answer's words, and
    /// the revision Undo names once the Host has held it.
    answers: std::collections::HashMap<String, (String, Option<i64>)>,
    /// A successful answer can beat the new stream's Host verification.
    /// Keep only its revision and the original Host deadline.
    pending_undo: HashMap<String, (i64, i64)>,
}

/// One desktop popup: who, what, and what its buttons do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Popup {
    pub title: String,
    pub body: String,
    /// The chat (qualified for another Host's).
    pub session: String,
    pub notification: Incoming,
    /// The chat is the one selected in this window: the window drops the
    /// popup while it has the focus.
    pub selected: bool,
}

impl Engine {
    // ---- queries ---------------------------------------------------------

    /// The Host keeps notification settings per event.
    pub fn notification_events_offered(&self) -> bool {
        self.notifications.offered
    }

    /// The Host's notification settings, once read.
    pub fn notification_settings(&self) -> Option<&Settings> {
        self.notifications.settings.as_ref()
    }

    /// The settings of the Host that holds this chat (another Host's for
    /// its chats), and the agent id they are keyed by there.
    pub fn notification_settings_for(&self, session: &str) -> Option<(&Settings, String)> {
        on_peer!(self.peer_ref(session), |engine, local| engine.notification_settings_for(local));
        if !self.notifications.offered {
            return None;
        }
        let agent_id = self.roster.find(session).map(|a| a.agent_id.clone()).filter(|id| !id.is_empty())?;
        Some((self.notifications.settings.as_ref()?, agent_id))
    }

    // ---- commands --------------------------------------------------------

    /// Turns an event on or off for every contact (the owner's choice).
    pub fn set_notification_event(&mut self, event: &str, on: bool) {
        let Some(settings) = self.notifications.settings.as_mut() else { return };
        let body = settings.set_global(event, on);
        self.post_notification_settings(body);
    }

    /// One contact's choice for an event: Some(on/off), or None to follow
    /// the owner's choice.
    pub fn set_agent_notification_event(&mut self, session: &str, event: &str, choice: Option<bool>) {
        on_peer!(self.peer_mut(session), |engine, local| engine.set_agent_notification_event(local, event, choice));
        let Some(agent_id) = self.roster.find(session).map(|a| a.agent_id.clone()).filter(|id| !id.is_empty()) else { return };
        let Some(settings) = self.notifications.settings.as_mut() else { return };
        let body = settings.set_agent(&agent_id, event, choice);
        self.post_notification_settings(body);
    }

    /// A contact's preset: All or Only when it needs me set its choices
    /// (and unmute it), Muted mutes it; Custom changes nothing.
    pub fn set_agent_notification_preset(&mut self, session: &str, preset: Preset) {
        on_peer!(self.peer_mut(session), |engine, local| engine.set_agent_notification_preset(local, preset));
        let Some(agent) = self.roster.find(session) else { return };
        let (agent_id, muted) = (agent.agent_id.clone(), agent.muted);
        match preset {
            Preset::Custom => {}
            Preset::Muted => self.set_agent_push_muted(session, true),
            Preset::All | Preset::NeedsMe => {
                if muted {
                    self.set_agent_push_muted(session, false);
                }
                if let Some(choices) = self.notifications.settings.as_mut().and_then(|s| s.agents.get_mut(&agent_id)) {
                    choices.muted = false;
                }
                let body = self.notifications.settings.as_mut().and_then(|s| s.set_preset(&agent_id, preset));
                if let Some(body) = body {
                    self.post_notification_settings(body);
                } else {
                    self.changes.push(Change::NotificationSettings);
                }
            }
        }
    }

    fn post_notification_settings(&mut self, body: Value) {
        self.changes.push(Change::NotificationSettings);
        self.api.post_json(SETTINGS_TAG, SETTINGS_PATH, body, None);
    }

    /// Asks the Host to mark the chat read; its receipt supplies the boundary.
    pub fn mark_chat_read(&mut self, session: &str) {
        self.mark_popup_read(session, "");
    }

    /// A popup action addresses the Host that originally displayed the alert.
    pub fn mark_popup_read(&mut self, session: &str, host: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .mark_popup_read(local, host));
        let agent = self
            .roster
            .find(session)
            .map(|row| row.agent_id.clone())
            .unwrap_or_default();
        self.mark_notification_read(session, host, &agent);
    }

    /// On a delayed button press, use the identity captured at display
    /// time. Another agent can now own the same session name.
    pub fn mark_notification_read(&mut self, session: &str, host: &str, agent: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .mark_notification_read(local, host, agent));
        if !self.server_info_loaded
            || self.notification_features_stale()
            || session.is_empty()
            || self.server_id.is_empty()
            || (!host.is_empty() && host != self.server_id)
            || (!agent.is_empty()
                && self
                    .roster
                    .find(session)
                    .is_some_and(|r| r.agent_id != agent))
        {
            return;
        }
        let mut body = json!({"session": session});
        let guard = if self.has_chat_cursors() {
            if agent.is_empty() {
                return;
            }
            body["if_agent_id"] = json!(agent);
            agent
        } else if self.notifications.offered {
            ""
        } else {
            return;
        };
        let tag = format!("chat-read:{}", json!([self.server_id, session, guard]));
        self.api.post_json(&tag, "/chat-read", body, None);
    }

    /// Answers a question from a popup's button, at the newest revision the
    /// desktop knows (Updates', else the push's). False when none is known:
    /// the caller opens the chat at it instead.
    pub fn answer_from_notification(&mut self, decision_id: &str, response_type: &str, option: &str) -> bool {
        on_peer!(self.owner_mut(decision_id), |engine, _local| engine.answer_from_notification(decision_id, response_type, option));
        self.answer_local_notification(decision_id, None, response_type, option)
    }

    fn answer_local_notification(&mut self, decision_id: &str, displayed: Option<i64>, response_type: &str, option: &str) -> bool {
        if response_type == ANSWERED {
            let held = self.notifications.answers.get(decision_id).and_then(|(_, revision)| *revision);
            return (displayed.is_none() || displayed == held)
                && option == UNDO
                && self.undo_from_notification(decision_id);
        }
        let undo_ms = self.notifications.undo.then_some(UNDO_MS);
        let words = self
            .notifications
            .questions
            .iter()
            .rev()
            .find(|q| q.notification.decision_id == decision_id)
            .and_then(|q| q.notification.options.iter().find(|c| c.id == option))
            .map(|c| c.label.clone())
            .unwrap_or_else(|| option.to_owned());
        // The newest the desktop knows: Updates' (live), else the push's.
        let listed = self.attention_items().iter().filter_map(Value::as_object).find(|item| json::string(item, "decision_id") == decision_id).map(|item| json::integer(item, "revision"));
        let pushed = self.notifications.questions.iter().rev().find(|q| q.notification.decision_id == decision_id).and_then(|q| q.notification.revision);
        let Some(revision) = listed.max(pushed).filter(|r| *r > 0) else { return false };
        if displayed.is_some_and(|shown| shown != revision) {
            return false;
        }
        match response_type {
            "approval" => {
                let choice = match option {
                    "yes" | "accepted" => "yes",
                    "no" | "rejected" => "no",
                    _ => return false,
                };
                self.resolve_decision_held(decision_id, choice, revision, undo_ms);
                self.notifications.answers.insert(decision_id.to_owned(), (words, None));
                true
            }
            "single_choice" => {
                let mut body = json!({"answer": {"option_id": option}});
                if let Some(undo_ms) = undo_ms {
                    body["undo_ms"] = json!(undo_ms);
                }
                // Not in Updates yet: the decision alone (the artifact only
                // names the card's status line there).
                let pushed = self.question(decision_id).map(|q| q.notification.artifact_id).filter(|a| !a.is_empty());
                let artifact = self.decision_artifact(decision_id).or(pushed).unwrap_or_default();
                self.send_decision(&artifact, decision_id, "resolve", body, revision);
                self.notifications.answers.insert(decision_id.to_owned(), (words, None));
                true
            }
            _ => false,
        }
    }

    /// A failed turn's popup button: sends the message again as its action
    /// says (`POST /turn-retry`, through the same call as the chat's card).
    /// False when the action does not send (switch_model, sign_in) or the
    /// failure is not known here: the caller opens the chat.
    pub fn retry_from_notification(&mut self, session: &str, message_id: &str) -> bool {
        on_peer!(self.peer_mut(session), |engine, local| engine.retry_from_notification(local, message_id));
        let Some(popup) = self.notifications.failures.iter().rev().find(|p| p.session == session && p.notification.message_id == message_id).cloned() else {
            return false;
        };
        let Some(failure) = popup.notification.failure.as_ref().filter(|f| f.retries()) else { return false };
        let error = failure.turn_error(message_id, &popup.body);
        let Some(action) = error.actions.first().cloned() else { return false };
        if !self.notification_target_matches(session, &popup.notification.host, &popup.notification.agent_id) {
            return false;
        }
        let owner = self.notifications.action_targets.then_some(popup.notification.agent_id.as_str());
        self.turn_retry_for(session, &error, &action, owner);
        true
    }

    /// Takes back an answer sent from a popup while the Host still holds
    /// it. False when there is nothing to take back (the caller opens the
    /// chat).
    fn undo_from_notification(&mut self, decision_id: &str) -> bool {
        let Some(revision) = self.notifications.answers.get(decision_id).and_then(|(_, r)| *r) else { return false };
        let path = format!("/decisions/{}/undo", clarp_core::endpoint::percent_encode_segment(decision_id));
        self.api.post_json(&format!("{UNDO_TAG}{decision_id}"), &path, json!({"expected_revision": revision}), None);
        true
    }

    /// The decision id an answer's reply is for (`update-action:decision:<id>`
    /// or `decision-answer:<artifact>|<id>`).
    fn answered_decision(tag: &str) -> Option<&str> {
        tag.strip_prefix("update-action:decision:").or_else(|| tag.strip_prefix("decision-answer:").and_then(|rest| rest.split_once('|').map(|(_, id)| id)))
    }

    /// An answer sent from a popup was taken: while the Host holds it, the
    /// chat's popup says what was answered and offers Undo. Looks only:
    /// Updates handles the reply too.
    pub(crate) fn notification_answer_json(&mut self, tag: &str, object: &Object) {
        let Some(decision_id) = Self::answered_decision(tag) else {
            return;
        };
        if !self.notifications.answers.contains_key(decision_id) {
            return;
        }
        let decision = object
            .get("artifact")
            .and_then(|a| a.get("decision"))
            .and_then(Value::as_object);
        let held = decision.filter(|d| d.get("undoable").and_then(Value::as_bool) == Some(true));
        let Some(held) = held.filter(|d| {
            d.get("decision_id")
                .and_then(Value::as_str)
                .is_none_or(|id| id == decision_id)
        }) else {
            self.notifications.answers.remove(decision_id);
            return;
        };
        let revision = json::integer(held, "revision");
        let until = held.get("undo_until").and_then(Value::as_i64);
        if self.notification_features_stale() {
            if let Some(until) = until {
                self.notifications
                    .pending_undo
                    .insert(decision_id.into(), (revision, until));
            } else {
                self.notifications.answers.remove(decision_id);
            }
            return;
        }
        self.offer_undo(decision_id, revision, until);
    }

    fn offer_undo(&mut self, decision_id: &str, revision: i64, until: Option<i64>) {
        let Some((words, _)) = self.notifications.answers.get(decision_id).cloned() else {
            return;
        };
        let Some(question) = self.question(decision_id) else {
            self.notifications.answers.remove(decision_id);
            return;
        };
        let now = chrono::Utc::now()
            .timestamp_millis()
            .saturating_add(self.host_clock_offset_ms(&question.session));
        if revision <= 0 || until.is_some_and(|end| end <= now) || !self.can_redisplay(&question) {
            self.notifications.answers.remove(decision_id);
            return;
        }
        self.notifications.answers.insert(decision_id.to_owned(), (words.clone(), Some(revision)));
        let mut notification = question.notification.clone();
        notification.event = ANSWERED.into();
        notification.response_type = ANSWERED.into();
        notification.revision = Some(revision);
        notification.notification_id.clear();
        notification.options = vec![Choice { id: UNDO.into(), label: notify_events::text("notify.action.undo") }];
        let body = notify_events::you_answered(&words);
        self.changes.push(Change::Notification(Popup { body, notification, selected: false, ..question }));
    }

    /// A question that popped up is on this card.
    pub(crate) fn question_popup_on(&self, artifact_id: &str) -> bool {
        !artifact_id.is_empty()
            && (self
                .notifications
                .questions
                .iter()
                .any(|q| q.notification.artifact_id == artifact_id)
                || self
                    .notifications
                    .pending
                    .iter()
                    .any(|pending| pending.question_on(artifact_id)))
    }

    /// The card of a question that popped up was read again (Updates reads
    /// it on `artifact-updated`): answered, dismissed or withdrawn elsewhere,
    /// its popup goes. An answer this desktop sent that the Host still holds
    /// for Undo keeps its popup until the hold ends.
    pub(crate) fn question_card_read(&mut self, artifact_id: &str, object: &Object) {
        if !self.question_popup_on(artifact_id) {
            return;
        }
        let Some(decision) = object.get("artifact").and_then(|a| a.get("decision")).and_then(Value::as_object) else { return };
        let status = json::string(decision, "status");
        if status.is_empty() || status == "pending" || decision.get("undoable").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let said = json::string(decision, "decision_id");
        let queued: Vec<_> = self
            .notifications
            .pending
            .iter()
            .filter_map(|p| p.closed(artifact_id, &said))
            .collect();
        for (session, id) in queued {
            self.apply_read(&session, self.server_id.clone(), ReadTarget::Decision(id));
        }
        let ended: Vec<Popup> = self
            .notifications
            .questions
            .iter()
            .filter(|q| q.notification.artifact_id == artifact_id && (said.is_empty() || q.notification.decision_id == said))
            .cloned()
            .collect();
        for popup in ended {
            let decision_id = popup.notification.decision_id;
            self.notifications.questions.retain(|q| q.session != popup.session || q.notification.host != popup.notification.host || q.notification.decision_id != decision_id);
            self.notifications.answers.remove(&decision_id);
            self.apply_read(&popup.session, popup.notification.host, ReadTarget::Decision(decision_id));
        }
    }

    fn question(&self, decision_id: &str) -> Option<Popup> {
        self.notifications.questions.iter().rev().find(|q| q.notification.decision_id == decision_id).cloned()
    }

    fn can_redisplay(&self, popup: &Popup) -> bool {
        let owner = &popup.notification;
        self.notifications.last_question.get(&popup.session) == Some(&owner.decision_id)
            && self.notification_target_matches(&popup.session, &owner.host, &owner.agent_id)
    }

    fn undo_answered(&mut self, decision_id: &str, object: &Object) {
        self.notifications.answers.remove(decision_id);
        if object.get("undone").and_then(Value::as_bool) != Some(true) {
            return;
        }
        // The undo creates a new pending revision. The original buttons
        // must stay stale, including before the attention refresh arrives.
        if let Some(decision) = object.get("artifact").and_then(|a| a.get("decision")).and_then(Value::as_object)
            && json::string(decision, "decision_id") == decision_id
            && json::string(decision, "status") == "pending"
            && let Some(revision) = decision.get("revision").and_then(Value::as_i64)
            && revision > 0
            && let Some(question) = self.notifications.questions.iter_mut().rev()
                .find(|q| q.notification.decision_id == decision_id)
            && question.notification.revision.is_none_or(|previous| revision > previous)
        {
            question.notification.revision = Some(revision);
            let mut popup = question.clone();
            if self.can_redisplay(&popup) {
                popup.notification.notification_id.clear();
                popup.selected = false;
                self.changes.push(Change::Notification(popup));
            }
        }
        self.load_updates();
    }

    fn undo_too_late(&mut self, decision_id: &str) {
        self.notifications.answers.remove(decision_id);
        let Some(mut question) = self.question(decision_id) else { return };
        if !self.can_redisplay(&question) {
            return;
        }
        self.notifications.last_question.remove(&question.session);
        question.notification.options.clear();
        question.notification.decision_id.clear();
        question.notification.event = ANSWERED.into();
        question.body = notify_events::text("notify.body.too_late");
        question.selected = false;
        self.changes.push(Change::Notification(question));
    }

    /// The artifact a decision in Updates belongs to.
    fn decision_artifact(&self, decision_id: &str) -> Option<String> {
        self.attention_items()
            .iter()
            .filter_map(Value::as_object)
            .find(|item| json::string(item, "decision_id") == decision_id)
            .map(|item| json::string(item, "artifact_id"))
            .filter(|id| !id.is_empty())
    }

    // ---- the Host --------------------------------------------------------

    /// `/server-info` answered: whether the Host keeps settings per event.
    pub(crate) fn notifications_server_info(&mut self, info: &Object) {
        self.notifications.refresh = None;
        self.notifications.probing = false;
        self.notifications.attempts = 0;
        self.notifications.action_targets = info.get("capabilities")
            .and_then(|c| c.get("features")).and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|v| v == "notification_action_target"));
        self.restore_notification_reads();
        let offered = self.module_enabled(clarp_core::modules::ClarpModule::Notifications)
            && info
                .get("capabilities")
                .and_then(|c| c.get("features"))
                .and_then(Value::as_array)
                .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(notify_events::FEATURE)));
        let was = (self.notifications.offered, self.notifications.settings.is_some());
        self.notifications.offered = offered;
        let cursors = info
            .get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|f| f.iter().any(|v| v == cursors::FEATURE));
        self.configure_chat_cursors(cursors);
        // The first stream can open successfully on a newer Host than
        // the initial HTTP handshake reached. A legacy focus can read
        // unseen work, so verify legacy semantics on the live connection.
        if !self.connected() && !cursors {
            self.invalidate_notification_features();
        }
        self.resume_notifications(None);
        if !self.notification_features_stale() {
            for (decision, (revision, until)) in
                std::mem::take(&mut self.notifications.pending_undo)
            {
                self.offer_undo(&decision, revision, Some(until));
            }
        }
        if !self.notification_features_stale()
            && let Some((session, explicit)) = self.notifications.cursors.pending_selection.take()
            && session == self.selected
        {
            if explicit && !cursors {
                self.clear_local_unread(&session);
            }
            self.focus_chat(&session, explicit);
        }
        self.notifications.undo = info
            .get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(UNDO_FEATURE)));
        if offered {
            self.api.get(SETTINGS_TAG, SETTINGS_PATH, &[]);
        } else {
            self.notifications.settings = None;
        }
        if was != (offered, self.notifications.settings.is_some()) {
            self.changes.push(Change::NotificationSettings);
        }
    }

    fn notification_cache(&self) -> Option<clarp_core::transcript_cache::TranscriptCache> {
        let cache = self.transcript_cache.as_ref()?;
        Some(clarp_core::transcript_cache::TranscriptCache::new(cache.root().join("notification-reads")))
    }

    // /server-info identifies the stream before it starts. Use its stable Host
    // identity both for the primary and for the same Host opened as a peer.
    fn restore_notification_reads(&mut self) {
        if self.notifications.storage_host == self.server_id {
            return;
        }
        self.notifications.storage_host = self.server_id.clone();
        self.notifications.routes.reset();
        self.notifications.boundaries.clear();
        self.notifications.last_question.clear();
        self.notifications.questions.clear();
        self.notifications.failures.clear();
        self.notifications.answers.clear();
        self.notifications.pending_undo.clear();
        self.notifications.cursors.clear();
        self.notifications.recent = Recent::default();
        self.notifications.decisions = decisions::Notices::default();
        self.notifications.pending.clear();
        self.notifications.unread.clear();
        let Some(cache) = self.notification_cache() else { return };
        let saved = cache.load(&self.server_id, "reads");
        self.notifications.cursors.restore(&saved);
        let history = cache.load(&self.server_id, "decision-notices");
        if history.contains_key("decision_notices") {
            self.notifications.decisions.restore(&history);
        } else if saved.contains_key("decision_notices") {
            self.notifications.decisions.restore(&saved);
            self.save_decision_notices();
        }
        for entry in json::array(&saved, "boundaries") {
            if let Some((owner, row)) = split_owner(entry, 4)
                && let Ok((host, session, epoch, position)) = serde_json::from_value(row)
            {
                self.notifications
                    .boundaries
                    .insert((host, session, epoch, owner), position);
            }
        }
        for entry in json::array(&saved, "unread") {
            if let Some((agent_id, row)) = split_owner(entry, 5)
                && let Ok((session, host, decision, epoch, position)) = serde_json::from_value(row)
            {
                self.notifications
                    .unread
                    .entry(session)
                    .or_default()
                    .insert(
                        UnreadSource {
                            host,
                            agent_id,
                            decision,
                            epoch,
                        },
                        position,
                    );
            }
        }
        self.restore_notification_badges();
    }

    fn save_notification_reads(&self) {
        let Some(cache) = self.notification_cache() else { return };
        let state = &self.notifications;
        if state.storage_host.is_empty() {
            return;
        }
        let boundaries = state
            .boundaries
            .iter()
            .map(|((host, session, epoch, agent), pos)| {
                with_owner(json!([host, session, epoch, pos]), agent)
            })
            .collect();
        let unread = state
            .unread
            .iter()
            .flat_map(|(session, entries)| {
                entries.iter().map(move |(source, pos)| {
                    with_owner(
                        json!([session, source.host, source.decision, source.epoch, pos]),
                        &source.agent_id,
                    )
                })
            })
            .collect();
        let mut snapshot = Object::new();
        snapshot.insert("boundaries".into(), Value::Array(boundaries));
        snapshot.insert("unread".into(), Value::Array(unread));
        snapshot.insert("chat_cursors".into(), state.cursors.save());
        snapshot.insert("waiting_chat_reads".into(), state.cursors.save_waiting());
        if let Err(error) = cache.save(&state.storage_host, "reads", &snapshot) {
            eprintln!("Engine: saving notification reads: {error}");
        }
    }

    pub(crate) fn forget_notification_reads(&mut self, extra_hosts: &[String]) {
        if let Some(cache) = self.notification_cache() {
            if !self.notifications.storage_host.is_empty() {
                cache.remove(&self.notifications.storage_host, "reads");
                cache.remove(&self.notifications.storage_host, "decision-notices");
            }
            for host in extra_hosts {
                if !host.is_empty() && host != &self.notifications.storage_host {
                    cache.remove(host, "reads");
                    cache.remove(host, "decision-notices");
                }
            }
        }
        self.notifications = Notifications::default();
    }

    pub(crate) fn restore_notification_badges(&mut self) {
        let mut changed = false;
        self.notifications.unread.retain(|session, entries| {
            let Some(agent) = self.roster.find(session) else { return true };
            let owner = &agent.agent_id;
            // A startup cache can still describe the previous occupant.
            // Only the live list may retire a source or bind a legacy one.
            if !self.restored_from_cache && !owner.is_empty() {
                let before = entries.len();
                entries.retain(|source, _| source.agent_id.is_empty() || source.agent_id == *owner);
                changed |= entries.len() != before;
                if entries.keys().any(|source| source.agent_id.is_empty()) {
                    for (mut source, position) in std::mem::take(entries) {
                        source.agent_id.clone_from(owner);
                        let last = entries.entry(source).or_default();
                        *last = (*last).max(position);
                    }
                    changed = true;
                }
            }
            if entries.keys().any(|source| source.agent_id.is_empty() || source.agent_id == *owner) {
                self.roster.mark_unread(session);
            }
            !entries.is_empty()
        });
        if changed {
            self.save_notification_reads();
        }
        if self.roster.take_changed() {
            self.changes.push(Change::Roster);
        }
    }

    /// Replies for the notification routes; true when it was one.
    pub(crate) fn notifications_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some(suffix) = tag.strip_prefix(routes::TAG) {
            self.finish_owner_lookup(suffix, Ok(object));
            return true;
        }
        if let Some(generation) = tag.strip_prefix(reconnect::TAG) {
            self.accept_notification_features(generation, object);
            return true;
        }
        if tag == SETTINGS_TAG {
            self.take_notification_settings(object);
            return true;
        }
        if let Some(decision_id) = tag.strip_prefix(UNDO_TAG) {
            self.undo_answered(decision_id, object);
            return true;
        }
        if let Some(scope) = tag.strip_prefix(cursors::READ_TAG) {
            self.visible_read_response(scope, object);
            return true;
        }
        if let Some(scope) = tag.strip_prefix("chat-read:") {
            if let Ok((host, session, guard)) =
                serde_json::from_str::<(String, String, String)>(scope)
                && host == self.server_id
                && object.get("ok").and_then(Value::as_bool) == Some(true)
                && object.get("session").and_then(Value::as_str) == Some(session.as_str())
                && (guard.is_empty()
                    || (json::string(object, "agent_id") == guard
                        && !object.contains_key("decision_id")
                        && self.accepts_cursor_events()
                        && object.contains_key("chat_cursor")))
            {
                self.chat_read_event(&session, object);
            }
            return true;
        }
        false
    }

    pub(crate) fn notifications_failure(&mut self, tag: &str, detail: &str, status: u16) -> bool {
        if let Some(suffix) = tag.strip_prefix(routes::TAG) {
            self.finish_owner_lookup(suffix, Err(status));
            return true;
        }
        if let Some(generation) = tag.strip_prefix(reconnect::TAG) {
            self.failed_notification_features(generation);
            return true;
        }
        if tag == SETTINGS_TAG {
            // The Host kept what it had: read it again and say why.
            eprintln!("Engine: notification settings failed: {detail}");
            if self.notifications.offered && self.module_enabled(clarp_core::modules::ClarpModule::Notifications) {
                self.api.get(SETTINGS_TAG, SETTINGS_PATH, &[]);
            }
            self.set_error(&format!("Could not change notifications: {detail}"));
            return true;
        }
        if let Some(decision_id) = tag.strip_prefix(UNDO_TAG) {
            eprintln!("Engine: undo of {decision_id} failed: {detail}");
            self.undo_too_late(decision_id);
            return true;
        }
        if let Some(scope) = tag.strip_prefix(cursors::READ_TAG) {
            self.visible_read_failed(scope, status);
            return true;
        }
        if let Some(session) = tag.strip_prefix("chat-read:") {
            // Read here already; the other devices learn it when the chat opens.
            eprintln!("Engine: marking {session} read on the Host failed: {detail}");
            return true;
        }
        false
    }

    fn take_notification_settings(&mut self, document: &Object) {
        let settings = Settings::parse(document);
        if self.notifications.settings.as_ref() != Some(&settings) {
            self.notifications.settings = Some(settings);
            self.changes.push(Change::NotificationSettings);
        }
    }

    // ---- the event stream ------------------------------------------------

    /// `notification-settings-changed`: the whole document, from any device.
    pub(crate) fn notification_settings_event(&mut self, event: &Object) {
        if !self.notifications.offered {
            return;
        }
        match event.get("settings").and_then(Value::as_object) {
            Some(document) => self.take_notification_settings(document),
            None => self.take_notification_settings(event),
        }
    }

    /// SSE and HTTP belong to the authenticated connection. An optional
    /// identity claim can confirm that scope, but cannot choose another one.
    fn notification_host_matches(&self, event: &Object) -> bool {
        !self.server_id.is_empty()
            && event.get("server_instance_id").is_none_or(|id| id.as_str() == Some(self.server_id.as_str()))
            && event.get("server_id").is_none_or(|id| id.as_str() == Some(self.server_id.as_str()))
    }

    pub(crate) fn accept_chat_focus(&self, session: &str, event: &Object) -> bool {
        let id = json::string(event, "agent_id");
        (!(event.contains_key("server_instance_id") || event.contains_key("server_id"))
            || self.notification_host_matches(event))
            && (id.is_empty() || self.roster.find(session).is_some_and(|r| r.agent_id == id))
    }

    /// Clears local unread state for a chat the user just opened on this Host
    /// (including stale entries from earlier Host epochs or positionless
    /// notifications that an authoritative boundary cannot match).
    pub(crate) fn clear_local_unread(&mut self, session: &str) {
        if session.is_empty() {
            return;
        }
        let mut changed = self.notifications.unread.remove(session).is_some();
        if self.roster.find(session).is_some_and(|a| a.unread) {
            self.mutate_roster(|r| r.clear_unread(session));
            changed = true;
        }
        if changed {
            self.save_notification_reads();
        }
    }

    pub(crate) fn chat_read_event(&mut self, session: &str, event: &Object) {
        let host = self.server_id.clone();
        if session.is_empty() || !self.notification_host_matches(event) {
            return;
        }
        let decision = json::string(event, "decision_id");
        if decision.is_empty()
            && self.accepts_cursor_events()
            && event.contains_key("chat_cursor")
            && !self.accept_cursor_read(session, event)
        {
            return;
        }
        if !self.notifications.offered && !self.has_chat_cursors() {
            return;
        }
        let target = if !decision.is_empty() {
            ReadTarget::Decision(decision)
        } else {
            let Some(mut order) = AlertOrder::parse(event, "read_through_ms", "read_through_seq")
            else {
                return;
            };
            // A legacy read may carry an agent id even while capability
            // negotiation is in flight. Its boundary is session-scoped.
            if !self.accepts_cursor_events()
                || (self.notification_features_stale() && !event.contains_key("chat_cursor"))
            {
                order.agent_id.clear();
            }
            ReadTarget::Through(order)
        };
        self.apply_read(session, host, target);
    }

    /// The Host can replay a large quiet history. Cursor changes should
    /// not serialize and write all those question ids on the UI thread.
    fn save_decision_notices(&self) {
        let Some(cache) = self.notification_cache() else { return };
        let host = &self.notifications.storage_host;
        if host.is_empty() {
            return;
        }
        let snapshot = Object::from_iter([("decision_notices".into(), self.notifications.decisions.save())]);
        if let Err(error) = cache.save(host, "decision-notices", &snapshot) {
            eprintln!("Engine: saving decision notices: {error}");
        }
    }

    fn remember_decision(&mut self, session: &str, decision: &str) -> bool {
        let fresh = self.notifications.decisions.remember(session, decision);
        if fresh {
            self.save_decision_notices();
        }
        fresh
    }

    fn apply_read(&mut self, session: &str, host: String, target: ReadTarget) {
        if host.is_empty() {
            return;
        }
        if let ReadTarget::Decision(id) = &target {
            self.remember_decision(session, id);
            if self.notifications.last_question.get(session) == Some(id) {
                self.notifications.last_question.remove(session);
            }
        }
        if let ReadTarget::Through(order) = &target {
            let scope = (
                host.clone(),
                session.into(),
                order.epoch.clone(),
                order.agent_id.clone(),
            );
            if self
                .notifications
                .boundaries
                .get(&scope)
                .is_some_and(|saved| *saved >= order.position)
            {
                return;
            }
            self.notifications.boundaries.insert(scope, order.position);
            if self
                .notifications
                .last_question
                .get(session)
                .and_then(|id| self.question(id))
                .is_some_and(|q| {
                    target.covers(q.notification.order.as_ref(), &q.notification.decision_id)
                })
            {
                self.notifications.last_question.remove(session);
            }
        }
        if let Some(unread) = self.notifications.unread.get_mut(session) {
            unread.retain(|source, position| {
                source.host != host
                    || match &target {
                        ReadTarget::Decision(id) => source.decision != *id,
                        ReadTarget::Through(end) => {
                            (!end.agent_id.is_empty() && source.agent_id != end.agent_id)
                                || source.epoch.as_ref() != Some(&end.epoch)
                                || !position.is_some_and(|p| p <= end.position)
                        }
                    }
            });
            let cleared = self.roster.find(session).is_some_and(|agent| {
                !unread.keys().any(|source| {
                    source.agent_id.is_empty() || source.agent_id == agent.agent_id
                })
            });
            if unread.is_empty() {
                self.notifications.unread.remove(session);
            }
            if cleared {
                self.mutate_roster(|r| r.clear_unread(session));
            }
        }
        self.restore_cursor_badge(session);
        self.save_notification_reads();
        self.changes.push(Change::NotificationRead(session.into(), host, target));
    }

    pub(crate) fn notification_event(&mut self, event: &Object) {
        let mut incoming = Incoming::parse(event);
        if (self.accepts_cursor_events() && !self.notification_host_matches(event))
            || self.defer_notification(event, &incoming)
            || !self.accepts_row_event(&incoming.session, event)
        {
            return;
        }
        if self.accepts_cursor_events()
            && (self.has_chat_cursors() || event.contains_key("chat_cursor"))
            && (!incoming.decision_id.is_empty()
                || matches!(
                    incoming.event.as_str(),
                    "job_done" | "helper_report" | "account" | "call"
                ))
        {
            incoming.unread = Some(false);
        }
        if self.notification_host_matches(event) {
            incoming.host = self.server_id.clone();
        }
        if (!self.notifications.offered && !self.has_chat_cursors()) || incoming.host.is_empty() {
            incoming.order = None;
        }
        let session = incoming.session.clone();
        let owned = self.has_chat_cursors()
            || (self.accepts_cursor_events()
                && (event.contains_key("chat_cursor") || !incoming.decision_id.is_empty()));
        if let Some(order) = &mut incoming.order {
            if !owned {
                order.agent_id.clear();
            }
            let scope = (
                incoming.host.clone(),
                session.clone(),
                order.epoch.clone(),
                order.agent_id.clone(),
            );
            if self
                .notifications
                .boundaries
                .get(&scope)
                .is_some_and(|end| order.position <= *end)
            {
                return;
            }
        }
        let cursor = if incoming.unread == Some(true) && incoming.decision_id.is_empty() {
            self.merge_chat_cursor(event)
        } else {
            None
        };
        if cursor == Some(true) {
            return;
        }
        let selected = session == self.selected;
        if cursor.is_none() && !selected && incoming.unread != Some(false) && !session.is_empty()
            && self.chat_cursor_unread(&session).is_none()
            && !self.roster.find(&session).is_some_and(|a| a.quiet || (self.has_chat_cursors() && (a.muted || a.role == "helper")))
        {
            let key = UnreadSource {
                host: incoming.host.clone(),
                // Legacy read boundaries still use the session, but its
                // local badge must not move with a recycled name.
                agent_id: if incoming.agent_id.is_empty() {
                    self.roster.find(&session).map(|a| a.agent_id.clone()).unwrap_or_default()
                } else {
                    incoming.agent_id.clone()
                },
                decision: incoming.decision_id.clone(),
                epoch: incoming.order.as_ref().map(|o| o.epoch.clone()),
            };
            let position = incoming.order.as_ref().map(|o| o.position);
            let entries = self.notifications.unread.entry(session.clone()).or_default();
            let changed = match entries.get_mut(&key) {
                Some(latest) => {
                    let next = (*latest).max(position);
                    let moved = next != *latest;
                    *latest = next;
                    moved
                }
                None => {
                    entries.insert(key, position);
                    true
                }
            };
            if changed {
                self.save_notification_reads();
            }
            self.mutate_roster(|r| r.apply_notification_event(event));
        }
        let quiet = self.roster.find(&session).is_some_and(|a| a.quiet);
        if event.get("type").and_then(Value::as_str) == Some("chat-unread") || !incoming.alerts(quiet) || (selected && !self.notifications.offered) {
            return;
        }
        if !incoming.decision_id.is_empty() && !incoming.host.is_empty() {
            if !self.remember_decision(&session, &incoming.decision_id) {
                return;
            }
            // The terminal Updates response can even predate the SSE replay.
            if !incoming.artifact_id.is_empty()
                && self.updates.artifacts().iter().any(|item| {
                    item.get("artifact_id").and_then(Value::as_str)
                        == Some(incoming.artifact_id.as_str())
                        && item.get("decision").is_some_and(|card| {
                            card.get("decision_id").and_then(Value::as_str)
                                == Some(incoming.decision_id.as_str())
                                && card
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .is_some_and(|status| !status.is_empty() && status != "pending")
                        })
                })
            {
                return;
            }
        }
        // Cursor-bearing replies already have a persisted per-agent
        // position. The legacy id alone can repeat in the same millisecond.
        if cursor.is_none() && !self.notifications.recent.first_time(&incoming.notification_id) {
            return;
        }
        // Words are made here, as the popup is shown: in the app's language now.
        let title = [incoming.title_text(), incoming.persona.clone()].into_iter().find(|t| !t.is_empty()).unwrap_or_else(|| session.clone());
        let mut body = incoming
            .body_text()
            .or_else(|| event.get("preview_parts").and_then(Value::as_object).and_then(clarp_core::chat_preview::line))
            .unwrap_or_else(|| clarp_core::decision_receipt::preview_line(&incoming.preview));
        // An approval's answers in the card's own words, where Updates lists it.
        if incoming.response_type == "approval" {
            let listed = self.attention_items().iter().filter_map(Value::as_object).find(|i| json::string(i, "decision_id") == incoming.decision_id).cloned();
            for choice in incoming.options.iter_mut() {
                let said = listed.as_ref().map(|i| json::string(i, if choice.id == "accepted" { "yes_label" } else { "no_label" })).unwrap_or_default();
                if !said.is_empty() && (choice.label == notify_events::text("notify.action.yes") || choice.label == notify_events::text("notify.action.no")) {
                    choice.label = said;
                }
            }
        }
        // A failed turn says what its card says, in the app's language.
        if let Some(failure) = &incoming.failure {
            let now = chrono::Utc::now().timestamp_millis();
            let sentence = failure.turn_error(&incoming.message_id, &body).sentence_in(clarp_core::turn_error_text::app_language(), now);
            if !sentence.is_empty() {
                body = sentence;
            }
        }
        if body.is_empty() {
            let key = format!("notify.body.{}", incoming.event);
            let words = notify_events::text(&key);
            body = if words == key { notify_events::text("notify.body.done") } else { words };
        }
        // Reusing a session name does not replace the mounted transcript.
        // Until the replacement's log lands its first alert still matters.
        let selected = selected
            && (!self.has_chat_cursors()
                || incoming.agent_id.is_empty()
                || self
                    .transcript_identity(&session)
                    .is_some_and(|(_, owner, _)| owner == incoming.agent_id));
        let popup = Popup {
            title,
            body,
            session,
            notification: incoming,
            selected,
        };
        if popup.notification.failure.is_some() {
            let failures = &mut self.notifications.failures;
            failures.push(popup.clone());
            let extra = failures.len().saturating_sub(QUESTIONS_KEPT);
            failures.drain(..extra);
        }
        if !popup.notification.decision_id.is_empty() {
            self.notifications.last_question.insert(
                popup.session.clone(),
                popup.notification.decision_id.clone(),
            );
            let questions = &mut self.notifications.questions;
            questions.retain(|q| q.session != popup.session || q.notification.host != popup.notification.host || q.notification.decision_id != popup.notification.decision_id);
            questions.push(popup.clone());
            let extra = questions.len().saturating_sub(QUESTIONS_KEPT);
            for expired in questions.drain(..extra) {
                if self.notifications.last_question.get(&expired.session)
                    == Some(&expired.notification.decision_id)
                {
                    self.notifications.last_question.remove(&expired.session);
                }
            }
        } else {
            self.notifications.last_question.remove(&popup.session);
        }
        self.changes.push(Change::Notification(popup));
    }
}
