//! Conversation selection, log pagination, eviction, caching, sending, and stopping.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_core::chat_key::{Session, only_here};
use clarp_core::conversation::{Conversation, LoadKind, Op as ConversationOp, Signal as ConversationSignal};
use clarp_core::json::{self, Object};
use clarp_core::transcript_cache::CacheWriter;
use clarp_net::by_agent;
use serde_json::{Value, json};

use crate::{
    Change, DELIVERY_TIMEOUT, Engine, MAX_INACTIVE_CONVERSATIONS, Message,
    TRANSCRIPT_SAVE_COOLDOWN, viewport,
};

/// A message that waits for the one before it in its chat.
pub(crate) struct PendingSend {
    pub(crate) client_id: String,
    pub(crate) body: Value,
    pub(crate) dictation: Option<crate::voice::DictationRecipient>,
    /// An agent had the app send it.
    agents: bool,
}

/// While its agent is busy a chat's write is put off by this much.
const TRANSCRIPT_SAVE_BUSY_RETRY: Duration = Duration::from_secs(2);

/// Whether `op` only says that a history read began, ended or was applied.
fn only_reads(op: &ConversationOp) -> bool {
    matches!(
        op,
        ConversationOp::Signal(ConversationSignal::LoadingChanged | ConversationSignal::BatchStarted | ConversationSignal::BatchFinished)
    )
}

impl Engine {
    // ---- selection and conversations ------------------------------------

    pub fn select(&mut self, session: &Session) {
        self.record_interaction(session);
        self.open_session(session, false);
        self.learn_skills_count(session);
    }

    /// The explorer can display a chat while the cursor is moving.
    /// Only committing that choice with Enter or a click counts as a visit.
    pub fn preview_chat(&mut self, session: &Session) {
        self.open_session(session, false);
    }

    /// Clear the local choice and retire focus on its owning Host. Merely
    /// moving keyboard focus to an artifact leaves the chat selected.
    pub(crate) fn take_chat_selection(&mut self) -> Session {
        let old = std::mem::take(&mut self.selected);
        if !old.is_empty() {
            self.cancel_pending_focus();
            if let Some((id, _)) = clarp_core::all_hosts::split(&old)
                && let Some(peer) = self.peers.list.iter_mut().find(|peer| peer.server_id == id)
            {
                peer.engine.take_chat_selection();
            }
        }
        old
    }

    pub(crate) fn open_session(&mut self, session: &Session, restoring: bool) {
        if session.is_empty() || only_here(session) {
            return;
        }
        if self.select_on_peer(session, restoring) {
            return;
        }
        self.wake_workspace();
        self.waiting_for_session_choice = false;
        let changed = self.selected != *session;
        let left = std::mem::replace(&mut self.selected, session.clone());
        if changed {
            self.end_coordination_visits(session);
            // The chat left takes its "not spoken" banner with it.
            self.with_conversation(&left, |c| c.set_voice_error(""));
        }
        // A new Host can focus the conversation without acknowledging
        // a reply the user has not seen. The visible transcript owns that read.
        if !restoring && self.server_info_loaded && !self.notification_features_stale() && self.chat_cursor_unread(session).is_none() {
            self.clear_local_unread(session);
        }
        if changed {
            self.ensure_conversation(session);
            self.changes.push(Change::Selection);
            if self.panes.tree.active_session() != *session {
                self.with_panes(|panes| panes.set_active_chat(session));
            }
            self.evict_inactive_conversations(MAX_INACTIVE_CONVERSATIONS);
        } else {
            self.touch_conversation(session);
        }
        self.live_chat_opened(session);
        if session.starts_with("pair:") {
            // A pair room has no Host focus.
            self.cancel_pending_focus();
            let latest = self.room(session).and_then(|r| r.get("latest_revision")).and_then(Value::as_i64).unwrap_or(0);
            self.mark_agent_conversation_seen(session, latest);
            self.open_log(session);
            return;
        }
        let janitor = self.roster.find(session).is_some_and(|a| a.janitor);
        if janitor {
            self.cancel_pending_focus();
            if !self.janitor_decisions {
                self.load_publications(session);
            }
        } else {
            self.focus_chat(session, !restoring);
        }
        self.open_log(session);
        self.request_recoverable_clips(session);
    }

    /// Opening a chat: what this client holds (in memory, else its cached
    /// copy, shown at once) and the delta after it; the tail when nothing.
    pub(crate) fn open_log(&mut self, session: &Session) {
        on_peer!(self.peer_mut(session), |engine, local| engine.open_log(local));
        self.check_cache_retirement();
        self.ensure_conversation(session);
        if self.conversations.get(session.as_str()).is_some_and(Conversation::needs_fresh_log) {
            self.request_tail(session, true);
            return;
        }
        let empty = self.conversations.get(session.as_str()).is_none_or(|c| c.is_empty() && c.latest_revision() == 0);
        if empty && !self.roster_rows.withheld.contains(session.as_str()) && self.cache_readable(session) && let Some(cache) = self.transcript_cache.clone() {
            let restored = if let Some(page) = self.take_prefetched(session) {
                self.restore_local_rows(session, |chat| {
                    *chat = *page;
                    true
                })
            } else {
                let snapshot = cache.load(&self.cache_key, session);
                !snapshot.is_empty() && self.restore_cached_log(session, &snapshot)
            };
            if restored {
                self.order_check.insert(session.to_string());
            }
        }
        let view_matches = self.read_for_its_view(session);
        if self
            .conversations
            .get(session.as_str())
            .is_some_and(|c| c.latest_revision() > 0)
            && view_matches
        {
            self.catching_up
                .insert(session.to_string(), self.outage.log_seq);
            self.request_delta(session);
        } else if !view_matches {
            self.request_tail(session, true);
        } else {
            self.request_tail(session, false);
        }
    }

    /// A chat's rows changed from the Host: cache them a moment later, at
    /// most once per cooldown. Skips scheduling when nothing durable changed.
    pub(crate) fn schedule_cache_save(&mut self, session: &str) {
        if session.is_empty()
            || self.roster_rows.withheld.contains(session)
            || !self.coordination_cacheable(session)
            || self.chat_view_log_query(session).is_some()
        {
            return;
        }
        let Some(token) = self.cache_writer() else {
            self.defer_peer_cache_save(session);
            return;
        };
        if self.roster_rows.awaiting_endpoint {
            return;
        }
        let Some(conversation) = self.conversations.get(session) else { return };
        if conversation.needs_fresh_log() || conversation.is_thin() || conversation.latest_revision() <= 0 || self.cache_saved_version.get(session) == Some(&conversation.durable_version()) {
            return;
        }
        if !self.cache_save_due.insert(session.to_owned()) {
            return;
        }
        let delay = Duration::from_millis(clarp_core::transcript_cache::SAVE_DELAY_MS);
        let cooling = self.cache_saved_at.get(session).map_or(Duration::ZERO, |at| TRANSCRIPT_SAVE_COOLDOWN.saturating_sub(at.elapsed()));
        self.after(delay.max(cooling), Message::CacheSaveDue { session: session.to_owned(), token });
    }

    /// Writes a chat's durable rows off the UI thread; not while its agent
    /// is busy (the reply is still changing), then once it settles.
    pub(crate) fn cache_save_due(&mut self, session: &str, token: Arc<CacheWriter>) {
        // Forget may already have been followed by a new timer for this chat.
        if self.cache_writer().is_none_or(|current| !Arc::ptr_eq(&current, &token)) || !self.cache_save_due.contains(session) {
            return;
        }
        if self.roster_rows.awaiting_endpoint || self.roster_rows.withheld.contains(session) {
            self.cache_save_due.remove(session);
            return;
        }
        if self.roster.find(session).is_some_and(|a| a.busy) || self.log_in_flight.contains(session) {
            self.after(TRANSCRIPT_SAVE_BUSY_RETRY, Message::CacheSaveDue { session: session.to_owned(), token });
            return;
        }
        self.cache_save_due.remove(session);
        if self.roster_rows.withheld.contains(session)
            || !self.coordination_cacheable(session)
            || self.chat_view_log_query(session).is_some()
        {
            return;
        }
        let Some(conversation) = self.conversations.get(session) else { return };
        if conversation.needs_fresh_log() || conversation.is_thin() || conversation.latest_revision() <= 0 {
            return;
        }
        let version = conversation.durable_version();
        if self.cache_saved_version.get(session) == Some(&version) {
            return;
        }
        let data = conversation.cache_data();
        self.cache_saved_version.insert(session.to_owned(), version);
        self.cache_saved_at.insert(session.to_owned(), Instant::now());
        let receipt = self.cache_receipt(session);
        let save = token.prepare_chat_save(session.to_owned(), data, move || {
            if let Some(receipt) = receipt { receipt.committed(); }
        });
        self.runtime.spawn_blocking(move || {
            if let Err(error) = save() {
                eprintln!("clarp-engine: transcript cache: {error}");
            }
        });
        self.evict_inactive_conversations(MAX_INACTIVE_CONVERSATIONS);
    }

    pub(crate) fn touch_conversation(&mut self, session: &str) {
        if session.is_empty() || !self.conversations.contains_key(session) {
            return;
        }
        if self.conversation_lru.back().map(String::as_str) != Some(session) {
            self.conversation_lru.retain(|s| s != session);
            self.conversation_lru.push_back(session.to_owned());
        }
    }

    pub(crate) fn protected_conversation_sessions(&self) -> HashSet<String> {
        let mut protected = HashSet::new();
        if !self.selected.is_empty() {
            protected.insert(self.selected.to_string());
        }
        if self.peer {
            protected.extend(self.live.shown.iter().cloned());
        } else {
            protected.extend(self.panes.tree.visible_sessions().into_iter().map(Session::to_string));
        }
        protected.extend(self.log_in_flight.iter().cloned());
        protected.extend(self.pending_log_mode.keys().cloned());
        protected.extend(self.cache_save_due.iter().cloned());
        self.protect_cache_timers(&mut protected);
        protected.extend(self.deliveries.values().map(|(s, _)| s.clone()));
        protected.extend(self.send_owners.values().map(|owner| owner.session.clone()));
        protected.extend(self.send_in_flight.keys().cloned());
        protected.extend(self.pending_sends.keys().cloned());
        protected.extend(self.tool_detail_requests.values().map(|(s, _)| s.clone()));
        for (session, conversation) in &self.conversations {
            if conversation.rows().iter().any(|m| m.pending || m.delivery_failed) {
                protected.insert(session.clone());
            }
        }
        protected
    }

    pub(crate) fn evict_conversation(&mut self, session: &str) {
        self.prefetch.forget(session);
        self.search_before_evict(session);
        self.feedback.remove(session);
        self.conversations.remove(session);
        self.presentation_cache.remove(session);
        self.order_check.remove(session);
        self.catching_up.remove(session);
        self.cache_saved_version.remove(session);
        self.live.viewport.deferred.remove(session);
        self.live.viewport.after_read.remove(session);
    }

    /// Enforces an LRU cap of `max_inactive` conversations not currently shown
    /// in any open pane or carrying in-flight/pending state.
    pub(crate) fn evict_inactive_conversations(&mut self, max_inactive: usize) {
        let protected = self.protected_conversation_sessions();
        let mut inactive = self.conversations.keys().filter(|s| !protected.contains(*s)).count();
        if inactive <= max_inactive {
            return;
        }
        self.conversation_lru.retain(|s| self.conversations.contains_key(s));
        let mut victims = Vec::with_capacity(inactive - max_inactive);
        for session in &self.conversation_lru {
            if inactive <= max_inactive {
                break;
            }
            if !protected.contains(session) {
                victims.push(session.clone());
                inactive -= 1;
            }
        }
        if inactive > max_inactive {
            let mut extra: Vec<String> = self
                .conversations
                .keys()
                .filter(|s| !protected.contains(*s) && !victims.contains(*s))
                .cloned()
                .collect();
            extra.sort();
            for session in extra {
                if inactive <= max_inactive {
                    break;
                }
                victims.push(session);
                inactive -= 1;
            }
        }
        for victim in &victims {
            self.evict_conversation(victim);
        }
        if !victims.is_empty() {
            let evicted: HashSet<&str> = victims.iter().map(String::as_str).collect();
            self.conversation_lru.retain(|s| !evicted.contains(s.as_str()));
        }
    }

    pub(crate) fn ensure_conversation(&mut self, session: &str) {
        if session.is_empty() || clarp_core::all_hosts::is_peer_session(session) {
            return;
        }
        if self.conversations.contains_key(session) {
            self.touch_conversation(session);
            return;
        }
        let mut conversation = Conversation::new();
        conversation.open_session(session);
        conversation.take_ops();
        self.conversations.insert(session.to_owned(), conversation);
        self.touch_conversation(session);
        self.evict_inactive_conversations(MAX_INACTIVE_CONVERSATIONS);
    }

    /// Runs `change` on a conversation and records what it changed; a
    /// confirmed delivery ends that send's wait.
    pub(crate) fn with_conversation<R>(&mut self, session: &str, change: impl FnOnce(&mut Conversation) -> R) -> Option<R> {
        let conversation = self.conversations.get_mut(session)?;
        let before = conversation.durable_version();
        let result = change(conversation);
        let durable_changed = conversation.durable_version() != before;
        if self.peer && self.transcript_cache.is_some() && durable_changed {
            self.transcript_scope.peer_rows_changed(session);
        }
        let ops = conversation.take_ops();
        // What a delta left out changes no row, only the durable version.
        if !durable_changed && !ops.is_empty() && ops.iter().all(only_reads) {
            self.changes.push(Change::HistoryRead(session.to_owned()));
        } else if !ops.is_empty() {
            self.changes.push(Change::Conversation(session.to_owned()));
            self.search.changed(session);
        }
        for op in ops {
            match op {
                ConversationOp::Signal(ConversationSignal::DeliveryConfirmed(client_id)) => self.delivery_confirmed(&client_id),
                // The Host's conversation moved on: load it afresh.
                ConversationOp::Signal(ConversationSignal::ReplacementRequired) => self.request_tail(session, true),
                _ => {}
            }
        }
        Some(result)
    }

    pub fn refresh_session(&mut self, session: &Session) {
        on_peer!(self.peer_mut(session), |engine, local| engine.refresh_session(local));
        self.request_tail(session, false);
    }

    pub fn load_older(&mut self, session: &Session) {
        self.read_older(session, 100, false);
    }

    /// The page of `limit` rows before the oldest loaded, for a jump to an
    /// older message. That may be one that was left out, so a chat that
    /// was not read whole is read so first, from its end.
    pub fn load_older_page(&mut self, session: &Session, limit: usize) {
        if self.can_read_whole(session) {
            self.request_tail(session, true);
        } else {
            self.read_older(session, limit, false);
        }
    }

    /// An older page of what Conversation view draws, past all that it
    /// leaves out. Every page after it is read so too, until the chat is
    /// read whole again.
    pub fn load_older_conversation(&mut self, session: &Session) {
        self.read_older(session, 100, true);
    }

    fn read_older(&mut self, session: &Session, limit: usize, alone: bool) {
        on_peer!(self.peer_mut(session), |engine, local| engine.read_older(local, limit, alone));
        if session.is_empty() || self.log_in_flight.contains(session.as_str()) {
            return;
        }
        self.ensure_conversation(session);
        if self.conversations.get(session.as_str()).is_some_and(Conversation::needs_fresh_log) {
            self.request_tail(session, true);
            return;
        }
        let (before, thin) = match self.conversations.get(session.as_str()) {
            Some(c) if c.has_more() && !c.is_empty() => (c.rows()[0].id.clone(), c.is_thin()),
            _ => return,
        };
        self.log_in_flight.insert(session.to_string());
        self.with_conversation(session, |c| c.set_loading(true));
        let limit = limit.max(1).to_string();
        let mut query = vec![("session", session.as_str()), ("limit", limit.as_str()), ("include_automated", "0"), ("before", before.as_str())];
        query.extend(self.coordination_query(session, false));
        if let Some(view) = self.chat_view_log_query(session).or_else(|| self.conversation_alone(session, alone || thin)) {
            query.push(("view", view));
        }
        let tag = self.log_request_sent(session, LoadKind::Older);
        self.api.get(&tag, "/log", &query);
    }

    pub(crate) fn begin_log_request(&mut self, session: &str, mode: &str) -> bool {
        if !self.log_in_flight.contains(session) {
            self.log_in_flight.insert(session.to_owned());
            return true;
        }
        let queued = self.pending_log_mode.get(session).cloned().unwrap_or_default();
        if queued.is_empty() || mode == "replace" || (mode == "tail" && queued != "replace") {
            self.pending_log_mode.insert(session.to_owned(), mode.to_owned());
        }
        false
    }

    pub(crate) fn continue_pending_log_request(&mut self, session: &str) {
        if self.log_in_flight.contains(session) {
            return;
        }
        match self.pending_log_mode.remove(session).as_deref() {
            Some("tail") => self.request_tail(session, false),
            Some("replace") => self.request_tail(session, true),
            Some("delta") => self.request_delta(session),
            _ => {}
        }
    }

    pub(crate) fn request_tail(&mut self, session: &str, replace: bool) {
        let session = if session.is_empty() { self.selected.to_string() } else { session.to_owned() };
        on_peer!(self.peer_mut(&session), |engine, local| engine.request_tail(local, replace));
        // A chat no pane shows reads its history once it is shown (#905).
        let read = if replace { viewport::Read::Replace } else { viewport::Read::Tail };
        if session.is_empty() || !self.history_now(&session, read) {
            return;
        }
        let replace = replace || self.take_deferred(&session) == Some(viewport::Read::Replace);
        if !self.begin_log_request(&session, if replace { "replace" } else { "tail" }) {
            return;
        }
        self.ensure_conversation(&session);
        self.with_conversation(&session, |c| c.set_loading(true));
        let mut query = vec![("session", session.as_str()), ("limit", "100"), ("include_automated", "0")];
        query.extend(self.coordination_query(&session, false));
        let log_view = self.chat_view_log_query(&session);
        if let Some(view) = log_view {
            query.push(("view", view));
        }
        self.chat_view.last_log_view.insert(session.clone(), log_view);
        let tag = self.log_request_sent(&session, if replace { LoadKind::Replace } else { LoadKind::Tail });
        self.api.get(&tag, "/log", &query);
    }

    pub(crate) fn request_delta(&mut self, session: &str) {
        let session = if session.is_empty() { self.selected.to_string() } else { session.to_owned() };
        on_peer!(self.peer_mut(&session), |engine, local| engine.request_delta(local));
        if self.conversations.get(&session).is_some_and(Conversation::needs_fresh_log) {
            self.request_tail(&session, true);
            return;
        }
        if session.is_empty() || !self.history_now(&session, viewport::Read::Delta) {
            return;
        }
        // A tail asked while the chat was hidden goes ahead instead.
        match self.take_deferred(&session) {
            Some(viewport::Read::Replace) => return self.request_tail(&session, true),
            Some(viewport::Read::Tail) => return self.request_tail(&session, false),
            _ => {}
        }
        if !self.begin_log_request(&session, "delta") {
            return;
        }
        self.ensure_conversation(&session);
        let after = self.conversations.get(&session).map_or(0, |c| c.latest_revision()).to_string();
        let mut query = vec![("session", session.as_str()), ("limit", "100"), ("include_automated", "0"), ("after_revision", after.as_str())];
        query.extend(self.coordination_query(&session, true));
        if let Some(view) = self.chat_view_log_query(&session) {
            query.push(("view", view));
        }
        let tag = self.log_request_sent(&session, LoadKind::Delta);
        self.api.get(&tag, "/log", &query);
    }

    pub(crate) fn apply_log(&mut self, session: &str, object: &Object, kind: LoadKind) {
        self.check_cache_retirement();
        self.log_in_flight.remove(session);
        let answered = self.outage.log_sent.remove(session);
        self.ensure_conversation(session);
        if kind == LoadKind::Delta
            && json::boolean(object, "has_more")
            && self.catching_up.contains_key(session)
        {
            // A chat opened from a copy over a page behind: its latest page
            // replaces it, so it opens at the end. Walking the backlog forward
            // a page at a time showed the chat far in the past while it
            // loaded (and every page moved the view); older rows come on
            // scrolling up, as for a chat opened fresh.
            self.order_check.remove(session);
            self.request_tail(session, true);
            self.continue_pending_log_request(session);
            self.catch_up_log(session, answered);
            return;
        }
        self.with_conversation(session, |c| c.apply_log(object, kind));
        // A failed read reports both a chat error and a Host banner. A
        // successful retry retires that exact banner, never another chat's
        // failure or an unrelated action that happened while it loaded.
        if self.error_source.strip_prefix("log-")
            .and_then(|source| source.split_once(':'))
            .is_some_and(|(_, failed)| failed == session)
            && self.conversations.get(session).is_some_and(|c| !c.history_failed())
        {
            self.clear_error();
        }
        // Where a first page has more, that is older than all of it.
        let to_its_end = kind != LoadKind::Delta || !json::boolean(object, "has_more");
        // A chat that has to be read anew is being read already.
        if kind != LoadKind::Older && to_its_end && !self.log_in_flight.contains(session) {
            self.live_log_read(session);
        }
        if kind == LoadKind::Delta {
            self.mutate_roster(|r| r.apply_log_delta(session, object));
        }
        self.schedule_cache_save(session);
        if kind == LoadKind::Delta && json::boolean(object, "has_more") {
            self.request_delta(session);
        } else if kind == LoadKind::Delta && self.order_check.remove(session) {
            // A cached copy kept the order it was saved in: once caught up,
            // the Host's tail puts drifted rows back.
            self.request_tail(session, false);
        } else if kind != LoadKind::Delta {
            self.order_check.remove(session);
        }
        // Reselecting a chat can queue its catch-up behind a request from
        // the previous visit. Only the new request (or the replacement
        // it requires) can release a read. Live updates can keep arriving.
        if kind != LoadKind::Older
            && !self.log_in_flight.contains(session)
            && let Some((number, asked)) = answered
            && asked != LoadKind::Older
            && self
                .catching_up
                .get(session)
                .is_some_and(|start| number > *start)
        {
            self.catching_up.remove(session);
            // A cache hit can settle with an empty delta and no row changes.
            // A verified archive may have no active row. Let the UI check
            // whether the loaded end is actually visible in either case.
            if self.has_chat_cursors() && self.selected == *session && self.selected_chat_unread() {
                self.changes.push(Change::Roster);
            }
        }
        self.continue_pending_log_request(session);
        self.ask_for_a_late_reply(session);
        self.viewport_log_settled(session);
        self.catch_up_log(session, answered);
        self.evict_inactive_conversations(MAX_INACTIVE_CONVERSATIONS);
    }

    // ---- sending ---------------------------------------------------------

    pub fn send(&mut self, text: &str) {
        let session = self.selected.clone();
        self.send_to(&session, text, false);
    }

    pub fn send_to(&mut self, session: &Session, text: &str, queue_if_busy: bool) {
        self.send_with_voice(session, text, queue_if_busy, None);
    }

    /// A send, carrying the dictation it came from (trace and
    /// transcription ids, hands-free) when there was one.
    pub(crate) fn send_with_voice(&mut self, session: &Session, text: &str, queue_if_busy: bool, voice: Option<crate::voice::Dictation<'_>>) {
        let trimmed = text.trim();
        if trimmed.is_empty() || session.is_empty() {
            return;
        }
        self.record_interaction(session);
        on_peer!(self.peer_mut(session), |engine, local| engine.send_with_voice(local, text, queue_if_busy, voice));
        self.ensure_conversation(session);
        self.mutate_roster(|r| r.record_outgoing_activity(session));
        let client_id = uuid::Uuid::new_v4().to_string();
        self.with_conversation(session, |c| c.add_optimistic_for(&client_id, trimmed, by_agent::acts()));
        self.post_send(session, &client_id, trimmed, queue_if_busy, voice);
    }

    /// Sends a failed message again under its own id (CLIENT-SEND-500). One
    /// that an agent had sent stays an agent's, whoever sends it again.
    pub(crate) fn resend_failed(&mut self, session: &Session, message_id: &str) -> bool {
        on_peer!(self.peer_mut(session), |engine, local| engine.resend_failed(local, message_id));
        let Some((client_id, text)) = self.with_conversation(session, |c| c.resend_failed(message_id)).flatten() else { return false };
        let agents = by_agent::acts() || self.was_sent_for_agent(session, message_id);
        by_agent::acting(agents, || self.post_send(session, &client_id, &text, false, None));
        true
    }

    pub(crate) fn was_sent_for_agent(&self, session: &str, message_id: &str) -> bool {
        self.conversations.get(session).is_some_and(|c| c.was_sent_for_agent(message_id))
    }

    /// POST /send for a row already shown, and wait for its answer.
    /// Serialized per session so rapid back-to-back sends reach the Host and
    /// confirm in exact FIFO send order.
    fn post_send(&mut self, session: &Session, client_id: &str, text: &str, queue_if_busy: bool, voice: Option<crate::voice::Dictation<'_>>) {
        let trimmed = text;
        let client_id = client_id.to_owned();
        self.set_sending(true);
        let mut body = json!({
            // "client" tells the Host the desktop sent it, so the reply is
            // not pushed to the phone.
            "session": session.as_str(), "text": trimmed, "client_msg_id": client_id, "client": "desktop",
            "synthesize_audio": !self.muted, "hands_free": voice.as_ref().is_some_and(|v| v.hands_free), "queue_if_busy": queue_if_busy,
        });
        self.send_while_working_field(&mut body);
        if let Some(v) = &voice {
            if !v.trace.is_empty() {
                body["trace_id"] = json!(v.trace);
            }
            if !v.transcription.is_empty() {
                body["transcription_id"] = json!(v.transcription);
            }
        }
        // Your own words stop the voice that was speaking.
        self.changes.push(Change::Silence);
        if self.send_in_flight.contains_key(session.as_str()) {
            self.pending_sends
                .entry(session.to_string())
                .or_default()
                .push_back(PendingSend { client_id, body, dictation: voice.map(|v| v.recipient), agents: by_agent::acts() });
            return;
        }
        self.dispatch_send(session, client_id, body);
    }

    fn dispatch_send(&mut self, session: &Session, client_id: String, mut body: Value) {
        self.set_sending(true);
        self.send_in_flight.insert(session.to_string(), client_id.clone());
        let over_the_organization = body["hands_free"] != true && self.should_buffer(session, &client_id);
        if over_the_organization && by_agent::acts() {
            // What an organization keeps for a computer has no place for whose
            // doing it is. This can be sent again once the computer is up.
            // i18n: chat, why an agent's message to an organization computer that is asleep was not sent
            let why = clarp_core::tr!("Could not send. Check the connection and try again.");
            self.with_conversation(session, |c| c.mark_delivery_failed_because(&client_id, &why));
            self.finish_send_in_flight(session, &client_id);
            self.set_sending(self.has_active_sends());
            return;
        }
        self.delivery_counter += 1;
        let token = self.delivery_counter;
        let owner = self.send_owners.entry(client_id.clone()).or_insert_with(|| crate::SendOwner {
            session: session.to_string(), unanswered: 0, latest: token,
        });
        owner.unanswered += 1;
        owner.latest = token;
        self.deliveries.insert(client_id.clone(), (session.to_string(), token));
        if over_the_organization {
            // The workspace has its own wake and delivery progress. It
            // does not have a running agent until the Host says so.
            self.send_via_edge(session, client_id, body, token);
        } else {
            self.begin_feedback(session, &client_id, token, &mut body);
            self.api.post_json(&format!("send:{token}:{client_id}"), "/send", body, None);
            self.after(DELIVERY_TIMEOUT, Message::DeliveryDue { session: session.to_string(), client_id, token });
        }
    }

    pub(crate) fn has_active_sends(&self) -> bool {
        !self.deliveries.is_empty() || self.pending_sends.values().any(|q| !q.is_empty())
    }

    /// Marks `client_id` no longer occupying `session`'s active POST /send slot
    /// and dispatches the next queued send for that session, if any.
    pub(crate) fn finish_send_in_flight(&mut self, session: &str, client_id: &str) {
        if self.send_in_flight.get(session).map(String::as_str) != Some(client_id) {
            return;
        }
        self.send_in_flight.remove(session);
        while let Some(next) = self.pending_sends.get_mut(session).and_then(|q| q.pop_front()) {
            // A preceding send may have held this recording through a
            // reassignment. Fail only that row and keep draining this FIFO.
            if next.dictation.as_ref().is_some_and(|recipient| self.dictation_recipient(session).as_ref() != Some(recipient)) {
                self.with_conversation(session, |c| c.mark_delivery_failed(&next.client_id));
                continue;
            }
            by_agent::acting(next.agents, || self.dispatch_send(&Session::new(session), next.client_id, next.body));
            break;
        }
        if self.pending_sends.get(session).is_some_and(|q| q.is_empty()) {
            self.pending_sends.remove(session);
            if !self.has_active_sends() {
                self.set_sending(false);
            }
        }
    }

    pub(crate) fn delivery_timed_out(&mut self, session: &str, client_id: &str, token: u64) {
        self.feedback_expired(session, client_id, token);
        let Some((session, _)) = self.deliveries.get(client_id).filter(|(_, t)| *t == token).cloned() else { return };
        self.deliveries.remove(client_id);
        self.with_conversation(&session, |c| c.mark_delivery_failed(client_id));
        self.finish_send_in_flight(&session, client_id);
        if !self.has_active_sends() {
            self.set_sending(false);
        }
    }

    /// One /send for `client_id` was answered: the chat it belongs to.
    pub(crate) fn send_answered(&mut self, client_id: &str) -> Option<String> {
        let owner = self.send_owners.get_mut(client_id)?;
        let session = owner.session.clone();
        owner.unanswered -= 1;
        if owner.unanswered == 0 {
            self.send_owners.remove(client_id);
        }
        Some(session)
    }

    pub(crate) fn delivery_confirmed(&mut self, client_id: &str) {
        self.deliveries.remove(client_id);
        if !self.has_active_sends() {
            self.set_sending(false);
        }
    }

    pub fn stop(&mut self) {
        let session = self.selected.clone();
        self.stop_session(&session);
    }

    pub fn stop_session(&mut self, session: &Session) {
        on_peer!(self.peer_mut(session), |engine, local| engine.stop_session(local));
        if !session.is_empty() {
            self.stop_preview(session);
            self.stop_requested(session);
            self.api.post_json(&format!("stop:{session}"), "/stop", json!({"session": session.as_str()}), None);
        }
    }

}

#[cfg(test)]
#[path = "contract_fixture_tests.rs"]
mod contract_fixture_tests;
