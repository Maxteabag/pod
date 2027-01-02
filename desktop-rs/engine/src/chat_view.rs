//! Conversation and Session views on the engine (feature `chat_view`,
//! issue 702): whether a chat's Host offers them, the Host's agent setting
//! (the snapshot's `chat_view`, written with `POST /agent-chat-view`), each
//! chat's own choice on this device and Clean chat (`clarp_core::chat_view`
//! says how they combine). Without the feature nothing here changes a chat.

use std::collections::HashMap;

use clarp_core::chat_key::Session;
use clarp_core::chat_view::{self, ChatView as Mode};
use clarp_core::conversation::Conversation;
use clarp_core::json::Object;
use serde_json::{Value, json};

use crate::{Change, Engine};

#[derive(Default)]
pub(crate) struct ChatView {
    /// `chat_view` was in the last `/server-info`.
    pub feature: bool,
    /// `casual_view` was in the last `/server-info` (contract 295).
    pub casual: bool,
    /// `conversation_fork` was in it.
    pub fork: bool,
    /// The `view=` query parameter used on the last `/log` tail read per session
    /// (`None` means the whole chat was fetched without a `view=` filter).
    pub last_log_view: HashMap<String, Option<&'static str>>,
    /// The turns whose left-out rows are being read: tag → (session, the
    /// turn's last row).
    work: HashMap<String, (String, String)>,
    /// What this engine's Host said of a chat's view, by its own session
    /// name, for the primary engine to settle: it keeps every chat's own
    /// choice and shows the errors, a peer chat's included.
    pub outcomes: Vec<Outcome>,
}

/// What a Host said of a chat's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Another device chose `value` (`agent-roster` kind `chat_view`).
    HostValue { session: String, value: &'static str },
    /// The Host refused or failed the write.
    Refused { session: String },
}

impl Outcome {
    fn qualified(self, server_id: &str) -> Outcome {
        let q = |s: String| if s.is_empty() || server_id.is_empty() || clarp_core::all_hosts::is_peer_session(&s) { s } else { clarp_core::all_hosts::qualify(server_id, &s) };
        match self {
            Outcome::HostValue { session, value } => Outcome::HostValue { session: q(session), value },
            Outcome::Refused { session } => Outcome::Refused { session: q(session) },
        }
    }
}

/// Features after which the chats held from before are read afresh, once
/// per Host: the conversation view only grows (contract 174), and a
/// helper's chat shows the turns other agents began (`helper_conversation`,
/// contract 175), so rows held from before lack their new view tags.
pub(crate) const READ_AFRESH_FEATURES: [(&str, &str); 2] =
    [("conversation_view_grows", "chatView/growsRead/"), ("helper_conversation", "chatView/helperConversationRead/")];

fn has(info: &Object, name: &str) -> bool {
    info.get("capabilities")
        .and_then(|c| c.get("features"))
        .and_then(Value::as_array)
        .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(name)))
}

impl Engine {
    /// This Host offers Conversation and Session views.
    pub fn chat_view_feature(&self) -> bool {
        self.chat_view.feature
    }

    /// This Host offers opt-in Casual chat view (`casual_view`, contract 295).
    pub fn casual_view_feature(&self) -> bool {
        self.chat_view.casual
    }

    /// The chat's own Host offers Conversation and Session views.
    pub fn chat_view_offered(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, _local| engine.chat_view_feature());
        self.chat_view.feature
    }

    /// The chat's own Host offers opt-in Casual chat view.
    pub fn casual_view_offered(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, _local| engine.casual_view_feature());
        self.chat_view.casual
    }

    /// Any Host this desktop reads offers Chat views (Settings › Chats lists it then).
    pub fn chat_view_anywhere(&self) -> bool {
        self.chat_view.feature || self.peers.list.iter().any(|p| p.engine.chat_view.feature)
    }

    /// Any Host this desktop reads offers Casual chat view.
    pub fn casual_view_anywhere(&self) -> bool {
        self.chat_view.casual || self.peers.list.iter().any(|p| p.engine.chat_view.casual)
    }

    /// The device's default chat view in Settings (`Session`, `Conversation`, or `Casual`).
    pub fn default_chat_view(&self) -> Mode {
        chat_view::default_view(&self.settings)
    }

    /// Sets the device's default chat view in Settings.
    pub fn set_default_chat_view(&mut self, value: &str) {
        let next = Mode::parse(value).unwrap_or(Mode::Session);
        if self.default_chat_view() == next {
            return;
        }
        chat_view::set_default_view(&mut self.settings, next);
        self.share_preferences_with_peers();
        self.changes.push(Change::Preferences);
        self.sync_open_chat_view_logs();
    }

    /// Clean chat: legacy boolean reflecting whether the default view is Conversation.
    pub fn clean_chat(&self) -> bool {
        self.default_chat_view() == Mode::Conversation
    }

    pub fn set_clean_chat(&mut self, on: bool) {
        self.set_default_chat_view(if on { chat_view::CONVERSATION } else { chat_view::SESSION });
    }

    /// The chat's own choice on this device: "conversation", "casual", "session", or
    /// None (it follows Settings).
    pub fn chat_view_own(&self, session: &str) -> Option<&'static str> {
        chat_view::own(&self.settings, &self.chat_key(session))
    }

    /// The Host's value for the chat's agent ("" when it says none).
    pub fn chat_view_host(&self, session: &str) -> String {
        self.roster().find(session).map(|a| a.chat_view.clone()).unwrap_or_default()
    }

    /// The unclamped view requested by own choice, Settings default, or the Host.
    fn chat_view_requested(&self, session: &str) -> Mode {
        chat_view::effective_with_default(
            self.chat_view_own(session),
            self.default_chat_view(),
            &self.chat_view_host(session),
        )
    }

    /// The effective view the chat draws: `Session` when its Host lacks `chat_view`,
    /// `Conversation` when `Casual` is requested on a Host without `casual_view`,
    /// otherwise the requested view.
    pub fn chat_view_mode(&self, session: &str) -> Mode {
        if !self.chat_view_offered(session) {
            return Mode::Session;
        }
        let requested = self.chat_view_requested(session);
        if requested == Mode::Casual && !self.casual_view_offered(session) {
            Mode::Conversation
        } else {
            requested
        }
    }

    /// The view the chat draws: "conversation", "casual", or "session"; always
    /// "session" when its Host lacks the feature.
    pub fn chat_view(&self, session: &str) -> &'static str {
        self.chat_view_mode(session).as_str()
    }

    /// Whether the chat draws a clean-chat view (`Conversation` or `Casual`).
    pub fn chat_view_conversation(&self, session: &str) -> bool {
        self.chat_view_mode(session).is_clean_chat()
    }

    /// Optional `view=` query value for `GET /log`: requests `"casual"` when in
    /// Casual view on a Host advertising `casual_view`, falling back to
    /// `"conversation"` on older Hosts; omits `view=` for Session and Conversation
    /// so Desktop keeps full rows for instant local `Show work`
    /// (`conversation_alone` is the exception).
    pub fn chat_view_log_query(&self, session: &str) -> Option<&'static str> {
        if !self.chat_view_offered(session) {
            return None;
        }
        let requested = self.chat_view_requested(session);
        if requested == Mode::Casual {
            Some(requested.wire_for_host(self.casual_view_offered(session)))
        } else {
            None
        }
    }

    /// The same for what is older than a page that Conversation view drew
    /// nothing of: whatever agents wrote to each other would be read page
    /// after page with nothing to show for it.
    pub(crate) fn conversation_alone(&self, session: &str, alone: bool) -> Option<&'static str> {
        (alone && self.chat_view_mode(session) == Mode::Conversation).then_some(chat_view::CONVERSATION)
    }

    /// Rows were left out between those that are here, and reading the
    /// chat whole brings them.
    pub fn can_read_whole(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine.can_read_whole(local));
        self.is_thin(session) && self.chat_view_log_query(session).is_none()
    }

    fn is_thin(&self, session: &str) -> bool {
        self.conversations.get(session).is_some_and(Conversation::is_thin)
    }

    /// Show work opens the turn that ends with `anchor`: its rows are read
    /// where the chat was not read whole.
    pub fn load_work(&mut self, session: &Session, anchor: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.load_work(local, anchor));
        let Some(rows) = self.conversations.get(session.as_str()).filter(|c| c.is_thin()).and_then(|c| c.work_to_read(anchor)) else { return };
        // What was written to the agent meanwhile stands among them.
        let limit = (rows + 20).min(500).to_string();
        let mut query = vec![("session", session.as_str()), ("limit", limit.as_str()), ("include_automated", "0"), ("before", anchor)];
        query.extend(self.coordination_query(session, false));
        let tag = format!("chat-work:{}", uuid::Uuid::new_v4());
        self.chat_view.work.insert(tag.clone(), (session.to_string(), anchor.to_owned()));
        self.api.get(&tag, "/log", &query);
    }

    /// The chat menu's choice: "default" (Follow Settings), or its own.
    pub fn chat_view_menu_value(&self, session: &str) -> &'static str {
        self.chat_view_own(session).unwrap_or("default")
    }

    /// The reader picks a view for the chat ("default" clears its own):
    /// it shows at once and the Host is told after; a refusal keeps the
    /// choice on this device and says so.
    pub fn set_chat_view(&mut self, session: &str, value: &str) {
        let key = self.chat_key(session);
        if key.is_empty() || !self.chat_view_offered(session) {
            return;
        }
        let choice = chat_view::decoded(value);
        let changed = self.chat_view_own(session) != choice;
        if changed {
            chat_view::set_own(&mut self.settings, &key, choice);
            self.share_preferences_with_peers();
            self.changes.push(Change::Preferences);
            self.changes.push(Change::Conversation(session.to_owned()));
        }
        if let Some(view) = choice {
            self.write_chat_view(session, view);
        }
        if changed {
            self.sync_chat_view_log(session);
        }
    }

    /// C in the chat: the other view, as the chat's own choice; false on
    /// a Host without the views.
    pub fn toggle_chat_view(&mut self, session: &str) -> bool {
        if session.is_empty() || !self.chat_view_offered(session) {
            return false;
        }
        let other = if self.chat_view_conversation(session) { chat_view::SESSION } else { chat_view::CONVERSATION };
        self.set_chat_view(session, other);
        true
    }

    fn write_chat_view(&mut self, session: &str, view: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.write_chat_view(local, view));
        if !self.chat_view.feature || session.is_empty() {
            return;
        }
        let Some(mode) = Mode::parse(view) else { return };
        let wire = mode.wire_for_host(self.chat_view.casual);
        self.api.post_json(&format!("agent-chat-view:{session}"), chat_view::WRITE_PATH, json!({"session": session, "chat_view": wire}), None);
    }

    /// Reloads an open chat's `/log` when its `view=` filter changed (entering
    /// or leaving Casual view, or upgrading from fallback to `casual`), and
    /// where Session view would show what was read for Conversation alone.
    pub(crate) fn sync_chat_view_log(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.sync_chat_view_log(local));
        if self.conversations.contains_key(session) && !self.read_for_its_view(session) {
            self.request_tail(session, true);
        }
    }

    /// Whether what is here of a chat was read as its view asks for it.
    pub(crate) fn read_for_its_view(&self, session: &str) -> bool {
        let read = self.chat_view.last_log_view.get(session).copied().flatten();
        read == self.chat_view_log_query(session) && !(self.is_thin(session) && self.chat_view_mode(session) == Mode::Session)
    }

    /// Checks every open chat (including peers) for a changed `/log?view=` filter.
    pub(crate) fn sync_open_chat_view_logs(&mut self) {
        let open: Vec<String> = self.conversations.keys().cloned().collect();
        for session in open {
            self.sync_chat_view_log(&session);
        }
        for peer in &mut self.peers.list {
            peer.engine.sync_open_chat_view_logs();
        }
    }

    /// The agent's own turn beside a conversation fork's, as one quiet
    /// line ("Temporary fork · Main working · Running a command"), when both gates allow it
    /// and that turn runs; None otherwise.
    pub fn chat_main_turn_line(&self, session: &str) -> Option<String> {
        on_peer!(self.peer_ref(session), |engine, local| engine.chat_main_turn_line(local));
        if !self.chat_view.fork || !self.roster.find(session).is_some_and(|a| a.conversation_fork) {
            return None;
        }
        // Who the agent's own turn works with: the agent row's
        // `working_with`, which names the turn the agent itself runs.
        let name = self.roster.find(session).filter(|a| chat_view::between_agents(&a.working_audience)).map(|a| a.working_with.clone()).unwrap_or_default();
        self.live.views.get(session).and_then(|v| v.main_turn()).and_then(|main| chat_view::main_turn_line(main, &name))
    }

    /// `/server-info` answered.
    pub(crate) fn chat_view_server_info(&mut self, info: &Object) {
        self.conversation_view_grows(info);
        let branches = has(info, "conversation_branches");
        if self.branches.offered != branches {
            self.branches.offered = branches;
            self.changes.push(Change::Preferences);
        }
        let (feature, casual, fork) = (
            has(info, chat_view::FEATURE),
            has(info, chat_view::CASUAL_FEATURE),
            has(info, chat_view::FORK_FEATURE),
        );
        if feature != self.chat_view.feature || casual != self.chat_view.casual || fork != self.chat_view.fork {
            let gained = feature && !self.chat_view.feature;
            let casual_changed = casual != self.chat_view.casual;
            (self.chat_view.feature, self.chat_view.casual, self.chat_view.fork) = (feature, casual, fork);
            self.changes.push(Change::Preferences);
            // Rows read before carry no tags: read the open chats again, so
            // their view can split them.
            if gained {
                let open: Vec<String> = self.conversations.keys().cloned().collect();
                for session in open {
                    self.request_tail(&session, true);
                    self.changes.push(Change::Conversation(session));
                }
            } else if casual_changed {
                self.sync_open_chat_view_logs();
            }
        }
    }

    /// A Host that newly lists `conversation_view_grows` (contract 174): a
    /// row that entered the conversation view never leaves it, and old turns
    /// may have gained answers below this desktop's cursor. Once per Host,
    /// its cached transcripts are dropped and the open chats read afresh;
    /// after that no read ever needs a removal.
    fn conversation_view_grows(&mut self, info: &Object) {
        if self.peer || self.cache_key.is_empty() {
            return;
        }
        let new: Vec<String> = READ_AFRESH_FEATURES
            .iter()
            .filter(|(feature, _)| has(info, feature))
            .map(|(_, prefix)| format!("{prefix}{}", self.cache_key))
            .filter(|key| !self.settings.boolean(key, false))
            .collect();
        if new.is_empty() {
            return;
        }
        self.prefetch.clear();
        if let Some(cache) = self.transcript_cache.as_ref() {
            match cache.all(&self.cache_key) {
                Ok(chats) => {
                    for (session, _) in chats {
                        cache.remove(&self.cache_key, &session);
                    }
                    self.cache_saved_version.clear();
                }
                Err(error) => eprintln!("Engine: could not list the cached chats to read them afresh: {error}"),
            }
        }
        let open: Vec<String> = self.conversations.keys().cloned().collect();
        for session in open {
            self.request_tail(&session, true);
            self.changes.push(Change::Conversation(session));
        }
        for key in new {
            self.settings.set(&key, true);
        }
    }

    /// `agent-roster` kind `chat_view`: another device's different choice
    /// replaces this device's own for that chat; the echo of this
    /// device's own write keeps it (settled by the primary engine).
    pub(crate) fn chat_view_roster(&mut self, event: &Object) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or_default();
        let session = event.get("session").and_then(Value::as_str).unwrap_or_default();
        let Some(value) = event.get("chat_view").and_then(Value::as_str).and_then(chat_view::decoded) else { return };
        if kind != chat_view::ROSTER_KIND || session.is_empty() {
            return;
        }
        self.chat_view.outcomes.push(Outcome::HostValue { session: session.to_owned(), value });
    }

    /// The primary engine settles what its Host and its peers said: a
    /// chat's own choice is its, kept by chat key, and so is the error line.
    pub(crate) fn settle_chat_views(&mut self, outcomes: Vec<Outcome>) {
        for outcome in outcomes {
            match outcome {
                Outcome::HostValue { session, value } => {
                    let casual_supported = self.casual_view_offered(&session);
                    if self.chat_view_own(&session).is_some_and(|own| {
                        Mode::parse(own).map(|m| m.wire_for_host(casual_supported)) != Some(value)
                    }) {
                        let key = self.chat_key(&session);
                        chat_view::set_own(&mut self.settings, &key, None);
                        self.share_preferences_with_peers();
                        self.changes.push(Change::Preferences);
                        self.changes.push(Change::Conversation(session.clone()));
                    }
                    self.sync_chat_view_log(&session);
                }
                Outcome::Refused { .. } => self.set_error(&chat_view::refused()),
            }
        }
    }

    /// This engine's outcomes, for the primary.
    pub(crate) fn take_chat_view_outcomes(&mut self) -> Vec<Outcome> {
        std::mem::take(&mut self.chat_view.outcomes)
    }

    /// A peer's outcomes, its chats named as the primary names them.
    pub(crate) fn qualified_chat_view_outcomes(&mut self, server_id: &str) -> Vec<Outcome> {
        self.take_chat_view_outcomes().into_iter().map(|o| o.qualified(server_id)).collect()
    }

    /// Replies for the write and for a turn's work; true when it was one.
    pub(crate) fn chat_view_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some((session, anchor)) = self.chat_view.work.remove(tag) {
            self.with_conversation(&session, |c| c.fill_before(&anchor, object));
            return true;
        }
        if !tag.starts_with("agent-chat-view:") {
            return false;
        }
        // The roster event follows; the snapshot brings the Host's value.
        self.request_snapshot();
        true
    }

    /// A refused or failed write: the choice stays on this device. A turn
    /// whose work could not be read is asked about when it opens again.
    pub(crate) fn chat_view_failure(&mut self, tag: &str) -> bool {
        if let Some((session, anchor)) = self.chat_view.work.remove(tag) {
            eprintln!("Engine: the work before {anchor} in {session} could not be read");
            return true;
        }
        let Some(session) = tag.strip_prefix("agent-chat-view:") else { return false };
        self.chat_view.outcomes.push(Outcome::Refused { session: session.to_owned() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::chat_view::{CASUAL, CONVERSATION, ChatView as Mode, SESSION};

    fn obj(value: Value) -> Object {
        value.as_object().cloned().unwrap_or_default()
    }

    fn engine_with(features: &[&str], agent_view: &str) -> Engine {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:9".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.server_id = "srv".into();
        engine.roster.apply_snapshot(&obj(json!({
            "agents": [{"session": "rachel", "agent_id": "a1", "chat_view": agent_view}]
        })));
        engine.chat_view_server_info(&obj(json!({
            "capabilities": {"features": features}
        })));
        engine
    }

    #[test]
    fn casual_snapshot_and_roster_event_decode_and_select_view_casual_log() {
        let mut e = engine_with(&["chat_view", "casual_view"], "casual");
        assert!(e.chat_view_offered("rachel"));
        assert!(e.casual_view_offered("rachel"));
        assert!(e.casual_view_anywhere());
        assert_eq!(e.chat_view_mode("rachel"), Mode::Casual);
        assert_eq!(e.chat_view("rachel"), CASUAL);
        assert!(e.chat_view_conversation("rachel"));
        assert_eq!(e.chat_view_log_query("rachel"), Some(CASUAL));

        // Per-chat selection overrides Host and clears cleanly on "default".
        e.set_chat_view("rachel", SESSION);
        assert_eq!(e.chat_view_own("rachel"), Some(SESSION));
        assert_eq!(e.chat_view("rachel"), SESSION);
        assert!(!e.chat_view_conversation("rachel"));
        assert_eq!(e.chat_view_log_query("rachel"), None);

        // Another device broadcasts casual via agent-roster kind: chat_view.
        e.chat_view_roster(&obj(json!({
            "type": "agent-roster",
            "kind": "chat_view",
            "session": "rachel",
            "chat_view": "casual"
        })));
        let outcomes = e.take_chat_view_outcomes();
        assert_eq!(outcomes, vec![Outcome::HostValue { session: "rachel".into(), value: CASUAL }]);
        e.settle_chat_views(outcomes);
        assert_eq!(e.chat_view_own("rachel"), None);
        assert_eq!(e.chat_view("rachel"), CASUAL);
        assert_eq!(e.chat_view_log_query("rachel"), Some(CASUAL));
    }

    #[test]
    fn older_host_without_casual_view_falls_back_to_conversation_view_and_log_query() {
        let mut e = engine_with(&["chat_view"], "session");
        assert!(e.chat_view_offered("rachel"));
        assert!(!e.casual_view_offered("rachel"));

        // Settings chooses Casual (e.g. synced from another Host with casual_view).
        e.set_default_chat_view(CASUAL);
        assert_eq!(e.default_chat_view(), Mode::Casual);
        assert!(!e.clean_chat());
        // Older Host degrades Casual to Conversation presentation and view=conversation fallback.
        assert_eq!(e.chat_view_mode("rachel"), Mode::Conversation);
        assert_eq!(e.chat_view("rachel"), CONVERSATION);
        assert!(e.chat_view_conversation("rachel"));
        assert_eq!(e.chat_view_log_query("rachel"), Some(CONVERSATION));

        // Switching Settings to Conversation keeps clean_chat true and omits /log?view=.
        e.set_default_chat_view(CONVERSATION);
        assert!(e.clean_chat());
        assert_eq!(e.chat_view("rachel"), CONVERSATION);
        assert_eq!(e.chat_view_log_query("rachel"), None);
    }

    #[test]
    fn settings_default_and_per_chat_selection_precedence_with_casual() {
        let mut e = engine_with(&["chat_view", "casual_view"], "session");
        e.set_default_chat_view(CASUAL);
        assert_eq!(e.chat_view("rachel"), CASUAL);
        assert_eq!(e.chat_view_menu_value("rachel"), "default");
        assert_eq!(e.chat_view_log_query("rachel"), Some(CASUAL));

        // Explicit per-chat Conversation overrides Settings Casual.
        e.set_chat_view("rachel", CONVERSATION);
        assert_eq!(e.chat_view("rachel"), CONVERSATION);
        assert_eq!(e.chat_view_menu_value("rachel"), CONVERSATION);
        assert_eq!(e.chat_view_log_query("rachel"), None);

        // Follow Settings restores Casual.
        e.set_chat_view("rachel", "default");
        assert_eq!(e.chat_view("rachel"), CASUAL);
        assert_eq!(e.chat_view_log_query("rachel"), Some(CASUAL));
    }
}
