//! Connection lifecycle, startup cache restoration, roster snapshots, and agent conversations.

use std::time::{Duration, Instant};

use clarp_core::json::{self, Object};
use clarp_core::roster::Roster;
use clarp_core::settings::{default_token, normalized_base_url};
use serde_json::{Value, json};
use url::Url;

use crate::{
    Change, Engine, Message, SNAPSHOT_ACTIVE_ONLY_PATH, SNAPSHOT_MIN_INTERVAL, SNAPSHOT_PATH,
    roster_freshness,
};

mod unanswered;

impl Engine {
    // ---- connection ----------------------------------------------------

    /// Connects to the configured Host, looking the credential up first
    /// when there is no token.
    pub fn start(&mut self) {
        self.restored_session = self.panes.tree.active_session();
        self.restore_startup_cache();
        self.default_all_hosts_once();
        self.apply_all_hosts();
        if !self.token.is_empty() {
            self.reconnect();
            return;
        }
        self.look_up_credential();
    }

    /// Shows the last cached roster and open pane transcripts on Frame 1
    /// before the Host answers `/agents/snapshot`.
    pub(crate) fn restore_startup_cache(&mut self) {
        if std::env::var_os("CLARP_EMPTY_STARTUP").is_some() {
            return;
        }
        let Some(cache) = self.transcript_cache.clone() else { return };
        let snapshot = if self.cached_roster_readable() { cache.load_roster(&self.cache_key) } else { Object::new() };
        if !snapshot.is_empty() && self.roster.agents().is_empty() {
            self.roster_rows.withheld.extend(snapshot.get("agents").and_then(Value::as_array)
                .into_iter().flatten().filter(|row| row["words_withheld"] == true)
                .filter_map(|row| row["session"].as_str().map(str::to_owned)));
            self.mutate_roster(|r| r.apply_snapshot(&snapshot));
            self.changes.push(Change::Roster);
            if let Some(count) = snapshot.get("archived_count").and_then(Value::as_u64).map(|n| n as usize) {
                self.archived_count = Some(count);
                self.changes.push(Change::Archive);
            } else {
                self.archived.apply_snapshot(&snapshot);
                if self.archived.take_changed() {
                    self.changes.push(Change::Archive);
                }
            }
            self.restored_from_cache = true;
            let restored = self.restored_session.clone();
            let first = Some(restored)
                .filter(|s| !s.is_empty() && (self.roster.find(s).is_some() || s.starts_with("pair:") || self.reads_peer_session(s)))
                .or_else(|| self.roster.first_session().map(str::to_owned));
            if let Some(first) = first.filter(|_| !self.waiting_for_session_choice && !self.peer) {
                self.selected = first.clone();
                self.ensure_conversation(&first);
                self.changes.push(Change::Selection);
                if self.panes.tree.active_session() != first {
                    self.panes.tree.set_active_session(&first);
                    let _ = self.panes.tree.take_signals();
                    self.changes.push(Change::Panes);
                }
            }
        } else if self.selected.is_empty() && !self.restored_session.is_empty() && !self.waiting_for_session_choice
            && !self.peer && self.cache_readable(&self.restored_session)
        {
            let cached = cache.load(&self.cache_key, &self.restored_session);
            if !cached.is_empty() {
                let first = self.restored_session.clone();
                self.restored_from_cache = true;
                self.selected = first.clone();
                self.ensure_conversation(&first);
                self.changes.push(Change::Selection);
            }
        }
        let mut sessions: Vec<String> = self
            .panes
            .tree
            .visible_sessions()
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !self.selected.is_empty() && !sessions.contains(&self.selected) {
            sessions.push(self.selected.clone());
        }
        for session in sessions.into_iter().filter(|s| !clarp_core::all_hosts::is_peer_session(s)) {
            if self.roster_rows.withheld.contains(&session) {
                continue;
            }
            self.ensure_conversation(&session);
            if !self.cache_readable(&session) {
                continue;
            }
            let cached = cache.load(&self.cache_key, &session);
            if !cached.is_empty() {
                self.restore_cached_log(&session, &cached);
            }
        }
    }

    pub(crate) fn credential_looked_up(&mut self, server: &str, token: String) {
        if normalized_base_url(server) != self.base_url || self.removal_pending(&self.base_url) {
            return;
        }
        let stored = !token.is_empty();
        if self.token.is_empty() {
            self.token = if token.is_empty() { default_token(&self.base_url) } else { token };
        }
        self.set_has_stored_credential(stored);
        self.connect_endpoint();
    }

    /// Overrides SSE watchdog and reconnect backoff timing (tests).
    pub fn set_sse_timing(&mut self, timing: clarp_core::endpoint::SseTiming) {
        self.sse.set_timing(timing);
    }

    pub(crate) fn request_server_info(&self) {
        let tag = format!("server-info:{}", self.api.media_generation());
        self.api.get(&tag, "/server-info", &[]);
    }

    pub fn reconnect(&mut self) {
        // A late Host probe can request a reconnect after Forget. Only a
        // deliberate new lookup may connect without a token in that case.
        if self.token.is_empty()
            && self.credential_removals.contains_key(&self.base_url)
            && (self.removal_pending(&self.base_url) || self.api.resolve("/server-info").is_none())
        {
            return;
        }
        // A new connection retires any earlier focus intent. The completion
        // of the current credential lookup enters connect_endpoint directly
        // so a click on its cached roster keeps its explicit status.
        self.cancel_pending_focus();
        self.connect_endpoint();
    }

    fn connect_endpoint(&mut self) {
        // Background peers reconnect independently. Wake them on actual chat intent.
        if !self.peer { self.wake_workspace(); }
        self.host_down.started = true;
        self.rooms_unsupported = false;
        let endpoint = match Url::parse(&self.base_url) {
            Ok(url) if url.host_str().is_some_and(|h| !h.is_empty()) => url,
            _ => {
                // i18n: pairing dialog, error: the computer address is not a web address
                self.set_error(&clarp_core::tr!("Enter a valid Pod address"));
                return;
            }
        };
        // A completed HTTP read can already have advanced its validator
        // while the matching roster is still waiting in the engine queue.
        let interrupted_snapshot = self.snapshot_in_flight;
        self.sse.stop();
        self.sse.set_endpoint(endpoint.clone(), &self.token);
        // Never carry writes into a new connection. A confirmed pane
        // choice is local and revalidated against Host and chat identities.
        let choices = std::mem::take(&mut self.branches.choices);
        let withheld = std::mem::take(&mut self.roster_rows.withheld);
        self.reset_for_reconnect();
        self.roster_rows.withheld = withheld;
        self.branches.choices = choices;
        // The features are read again from /server-info.
        self.server_info_loaded = false;
        self.reset_module_catalogue();
        self.reset_pulse_lab();
        self.reset_provider();
        self.host_modules = clarp_core::modules::HostModuleManifest::default();
        self.reconcile_features();
        self.reset_launch_capabilities();
        self.reset_live();
        self.reset_lanes();
        self.warming = Default::default();
        self.reset_form_events();
        self.reset_artifact_summary();
        self.reset_render_specs();
        self.reset_host_status();
        self.reset_host_update();
        self.reset_loaded_skills();
        self.api.set_endpoint(endpoint, &self.token);
        self.roster_rows.awaiting_endpoint = false;
        if interrupted_snapshot {
            // The previous generation can no longer publish a validator.
            // A fully applied roster keeps its ordinary reconnect hit.
            self.forget_snapshot_validators();
        }
        self.enable_cache_saves();
        self.await_avatar_identity();
        self.changes.push(Change::Endpoint);
        let unanswered = std::mem::take(&mut self.outage.unanswered);
        self.set_error(&unanswered);
        self.set_connecting(true);
        // Still out of reach after the grace: say so again, not "connecting".
        if !self.outage.outage.shown() {
            self.set_connection_state("connecting");
        }
        self.outage_reconnecting();
        self.request_server_info();
        self.force_snapshot();
        if self.restored_from_cache && !self.selected.is_empty() && !clarp_core::all_hosts::is_peer_session(&self.selected) {
            let selected = self.selected.clone();
            if !selected.starts_with("pair:") && !self.roster.find(&selected).is_some_and(|a| a.janitor) {
                self.focus_chat(&selected, false);
            }
            self.open_log(&selected);
            self.request_recoverable_clips(&selected);
            let shown: Vec<String> = self
                .panes
                .tree
                .visible_sessions()
                .into_iter()
                .filter(|s| !s.is_empty() && *s != selected)
                .map(str::to_owned)
                .collect();
            for session in shown {
                self.open_log(&session);
            }
        }
    }

    /// A list was read but not applied: the next read must bring it whole,
    /// never "not modified" against the one that was dropped.
    pub(crate) fn forget_snapshot_validators(&mut self) {
        self.api.clear_conditional_etag(SNAPSHOT_PATH);
        self.api.clear_conditional_etag(SNAPSHOT_ACTIVE_ONLY_PATH);
    }

    pub(crate) fn abandon_snapshot(&mut self) {
        self.roster_saved = false;
        self.snapshot_generation += 1;
        self.snapshot_in_flight = false;
        self.snapshot_scheduled = false;
        self.snapshot_dirty = false;
        self.snapshot_retry = 0;
        self.freshness.abandoned();
        self.changes.push(Change::RosterFreshness);
    }

    /// Replies from the previous endpoint will be dropped before dispatch.
    /// Release their UI waiters and retire the outstanding room refresh.
    pub(crate) fn release_pending_reads(&mut self) {
        self.rooms_in_flight = false;
        self.rooms_dirty = false;
        self.rooms_refresh += 1;
        self.pending_log_mode.clear();
        for session in std::mem::take(&mut self.log_in_flight) {
            self.with_conversation(&session, |c| c.set_loading(false));
        }
    }

    /// A replacement endpoint or pairing invalidates all old receipt watches.
    pub(crate) fn reset_transient_state(&mut self) {
        for client in self.edge.pending.drain() {
            self.send_owners.remove(&client);
        }
        self.reset_for_reconnect();
    }

    pub(crate) fn reset_for_reconnect(&mut self) {
        self.settle_unanswered();
        self.reset_send_settings_requests();
        self.reset_proactive_requests();
        self.reset_janitor_defaults_requests();
        self.reset_visible_read_attempts();
        // The old stream's queued disconnect will expire with its
        // endpoint, so retire the connection indicator here.
        if std::mem::take(&mut self.connected) {
            self.changes.push(Change::Connection);
        }
        // A Host change can wait for a keyring lookup. Do not let old
        // replies or queued refreshes run against the previous endpoint
        // while the roster already belongs to the new Host.
        self.reset_roster_rows();
        self.roster_rows.awaiting_endpoint = true;
        // Responses from the previous endpoint can no longer finish
        // the pending rooms request. Retire its timer as well.
        self.rooms_in_flight = false;
        self.rooms_dirty = false;
        self.rooms_refresh += 1;
        self.snapshot_last = None;
        self.snapshot_scheduled = false;
        // Replies from the old endpoint generation are discarded. A fresh
        // snapshot will reconcile any fork accepted before the disconnect.
        self.branches = Default::default();
        self.history = Default::default();
        self.reset_transcript_images();
        self.suspend_updates();
        self.suspend_publications();
        self.suspend_native();
        self.presentation_cache.clear();
        self.roster_loaded = false;
        self.abandon_snapshot();
        self.archived_loading = false;
        self.archived_dirty = true;
        self.archived_generation += 1;
        self.release_pending_reads();
        self.prefetch.clear();
        self.drop_feedback();
        // Reopening the Host stream does not cancel a separate Org request.
        // Preserve its slot, pending row and status poll on this same Host.
        self.send_in_flight.retain(|_, id| self.edge.pending.contains(id));
        for (session, queued) in std::mem::take(&mut self.pending_sends) {
            if self.send_in_flight.contains_key(&session) {
                self.pending_sends.insert(session, queued);
                continue;
            }
            for pending in queued {
                self.with_conversation(&session, |c| c.mark_delivery_failed(&pending.client_id));
            }
        }
        for (client, (session, counter)) in std::mem::take(&mut self.deliveries) {
            if self.edge.pending.contains(&client) {
                self.deliveries.insert(client, (session, counter));
            } else {
                self.with_conversation(&session, |c| c.mark_delivery_failed(&client));
            }
        }
        // No answer can come for the others: they no longer hold their chats.
        self.send_owners.retain(|client, _| self.edge.pending.contains(client));
        self.set_sending(self.has_active_sends());
    }

    pub(crate) fn set_connecting(&mut self, value: bool) {
        if self.connecting != value {
            self.connecting = value;
            self.changes.push(Change::Connection);
        }
    }
    pub(crate) fn set_connection_state(&mut self, value: &str) {
        if self.connection_state != value {
            self.connection_state = value.into();
            self.changes.push(Change::Connection);
            if value == "live" {
                self.live_epoch += 1;
                self.media_back_online();
            } else if value == "unauthorized" {
                // An explicit refusal ends even the saved roster's access.
                self.set_avatar_scope(None, false);
            }
        }
    }

    /// How many times the connection to `host` (this engine's or a peer's
    /// base URL) has turned live; None for a Host this engine does not
    /// read. A picture that failed under an older epoch is fetched again.
    pub fn live_epoch(&self, host: &str) -> Option<u64> {
        if self.base_url == host {
            return Some(self.live_epoch);
        }
        self.peers.list.iter().find(|peer| peer.url == host).map(|peer| peer.engine.live_epoch)
    }
    pub(crate) fn set_error(&mut self, message: &str) {
        self.error_source.clear();
        let words = std::mem::take(&mut self.outage.undelivered);
        if self.error != message || !words.is_empty() {
            self.error = message.into();
            self.changes.push(Change::Error);
        }
    }
    pub fn clear_error(&mut self) {
        self.set_error("");
    }
    /// The banner's dismiss: the Host's error and the open conversation's,
    /// which a failed fetch sets too (clearing one leaves the other showing).
    pub fn dismiss_error(&mut self) {
        self.set_error("");
        let session = self.selected.clone();
        on_peer!(self.peer_mut(&session), |engine, _local| engine.dismiss_error());
        self.with_conversation(&session, |c| {
            c.dismiss_error();
            c.set_voice_error("");
        });
    }
    pub(crate) fn set_sending(&mut self, value: bool) {
        if self.sending != value {
            self.sending = value;
            self.changes.push(Change::Sending);
        }
    }

    // ---- roster --------------------------------------------------------

    /// Fetches the roster now (the Refresh agents command), even while a
    /// retry after a failure is waiting.
    pub fn refresh_agents(&mut self) {
        self.force_snapshot();
    }

    /// A snapshot now: a waiting retry is cancelled (this request is it).
    pub(crate) fn force_snapshot(&mut self) {
        self.snapshot_retry = 0;
        self.request_snapshot();
    }

    /// A snapshot soon. While one is on its way, or a retry after a failure
    /// waits, the roster is only marked dirty: that request (or the one
    /// after it) brings the change, and requests never stack.
    pub(crate) fn request_snapshot(&mut self) {
        if self.roster_rows.awaiting_endpoint {
            return;
        }
        if self.snapshot_in_flight || self.snapshot_retry != 0 {
            self.snapshot_dirty = true;
            return;
        }
        if let Some(elapsed) = self.snapshot_last.map(|t| t.elapsed()).filter(|e| *e < SNAPSHOT_MIN_INTERVAL) {
            if !self.snapshot_scheduled {
                self.snapshot_scheduled = true;
                self.after(SNAPSHOT_MIN_INTERVAL - elapsed, Message::SnapshotDue(self.api.media_generation()));
            }
            return;
        }
        self.roster_rows.masked_snapshot.clear();
        self.snapshot_in_flight = true;
        // Sent now, it covers every change marked before it (one marked
        // while an earlier request failed in an outage included).
        self.snapshot_dirty = false;
        self.snapshot_last = Some(Instant::now());
        self.snapshot_generation += 1;
        self.freshness.started();
        self.changes.push(Change::RosterFreshness);
        let path = if self.snapshot_without_archived { SNAPSHOT_ACTIVE_ONLY_PATH } else { SNAPSHOT_PATH };
        self.api.get_if_modified_with_timeout(&format!("snapshot:{}", self.snapshot_generation), path, self.snapshot_timeout);
    }

    pub(crate) fn complete_snapshot_request(&mut self) {
        self.confirm_relaunch_roster();
        self.snapshot_in_flight = false;
        self.snapshot_retry = 0;
        self.freshness.succeeded(std::time::SystemTime::now());
        self.changes.push(Change::RosterFreshness);
        if std::mem::take(&mut self.snapshot_dirty) {
            self.after(Duration::from_millis(100), Message::SnapshotDue(self.api.media_generation()));
        }
    }

    /// The roster shown is kept and marked stale; the next try waits out
    /// the back-off and also covers any roster change marked meanwhile.
    pub(crate) fn snapshot_failed(&mut self, detail: &str) {
        self.snapshot_in_flight = false;
        let failures = self.freshness.failed(detail);
        self.changes.push(Change::RosterFreshness);
        let delay = roster_freshness::retry_delay(failures);
        eprintln!("Engine: the agent list is stale ({failures} failed in a row: {detail}); retrying in {} s", delay.as_secs());
        self.snapshot_retry_counter += 1;
        self.snapshot_retry = self.snapshot_retry_counter;
        self.after(delay, Message::SnapshotRetryDue(self.snapshot_retry));
    }

    pub(crate) fn snapshot_retry_due(&mut self, token: u64) {
        if token != self.snapshot_retry {
            return;
        }
        self.snapshot_retry = 0;
        if (!self.connected && self.outage_active())
            || (self.outage_active() && self.viewport_streaming() && self.live.viewport.stream_id.is_none())
        {
            // Event stream is down or not yet named during an outage: wait for
            // reconnect / catch-up instead of spinning redundant `/agents/snapshot`
            // fetches before the stream's opening.
            self.snapshot_dirty = true;
            return;
        }
        self.snapshot_dirty = false;
        self.request_snapshot();
    }

    pub(crate) fn mutate_roster<R>(&mut self, change: impl FnOnce(&mut Roster) -> R) -> R {
        let result = change(&mut self.roster);
        if self.roster.take_changed() {
            self.changes.push(Change::Roster);
        }
        result
    }

    pub(crate) fn apply_snapshot(&mut self, object: &Object) {
        let incoming = self.snapshot_generation;
        self.snapshot_applied = true;
        self.restored_from_cache = false;
        if self.live.enabled {
            self.live_explanations(object.get("tool_explanations").and_then(Value::as_object));
        }
        self.list_visibility(object);
        let changes_before = self.changes.len();
        self.mutate_roster(|r| r.apply_snapshot(object));
        let includes_archive = object.get("archived_count").and_then(Value::as_u64).is_none();
        self.roster_rows.snapshot_received(&self.roster, includes_archive);
        self.restore_notification_badges();
        self.snapshot_chat_cursors(object);
        let roster_changed = self.changes.len() > changes_before;
        if !self.roster_loaded {
            self.roster_loaded = true;
            if !roster_changed {
                self.changes.push(Change::Roster);
            }
        }
        let mut archive_changed = false;
        if let Some(host_count) = object.get("archived_count").and_then(Value::as_u64).map(|n| n as usize) {
            if !self.archived_loaded && !self.archived.agents().is_empty() {
                let empty = serde_json::Map::from_iter([("agents".to_owned(), Value::Array(Vec::new()))]);
                self.archived.apply_snapshot(&empty);
                let _ = self.archived.take_changed();
                archive_changed = true;
            }
            self.archived.retain_archived(|session| self.roster.find(session).is_none());
            archive_changed |= self.archived.take_changed();
            if self.archived_count != Some(host_count) {
                self.archived_count = Some(host_count);
                self.archived_dirty = true;
                archive_changed = true;
            }
            if archive_changed {
                self.changes.push(Change::Archive);
            }
            if self.archived_open && self.archived_dirty && !self.archived_loading {
                self.load_archived_agents();
            }
        } else {
            self.archived_count = None;
            self.archived_loaded = true;
            self.archived_dirty = false;
            self.archived_next_cursor = None;
            self.archived.apply_snapshot(object);
            archive_changed = self.archived.take_changed();
            if archive_changed {
                self.changes.push(Change::Archive);
            }
        }
        self.cache_roster(object, roster_changed || archive_changed);
        self.schedule_agent_conversations();
        self.coordination_reloads();
        self.sync_open_chat_view_logs();
        self.transit_snapshot();
        self.open_shown_panes();
        if self.lifecycle_snapshot(object) {
            return;
        }
        self.prune_notification_routes(incoming);
        let selected_known = self.roster.find(&self.selected).is_some()
            || self.verified_route(&self.selected).is_some()
            || self.selected.starts_with("pair:")
            || self.reads_peer_session(&self.selected);
        if (self.selected.is_empty() || !selected_known) && !self.peer {
            // A restored layout reopens its active chat when it still exists.
            let restored = std::mem::take(&mut self.restored_session);
            let first = Some(restored)
                .filter(|s| self.roster.find(s).is_some() || s.starts_with("pair:") || self.reads_peer_session(s))
                .or_else(|| self.roster.first_session().map(str::to_owned));
            match first {
                Some(first) if !self.waiting_for_session_choice && self.panes.tree.active_is_artifact() => {
                    // Opening a report can beat the initial roster. Selecting
                    // here would replace the reader and mark the chat read.
                    // Let ordinary pane focus perform that selection later.
                    let previous = self.take_chat_selection();
                    if !previous.is_empty() { self.changes.push(Change::Selection); }
                    if !self.panes.tree.zoomed_pane_id().is_empty() || self.panes.tree.visible_sessions().contains(&previous.as_str()) {
                        self.with_panes(|p| p.fill_reader_companion(&previous, &first));
                    }
                }
                Some(first) if !self.waiting_for_session_choice => self.open_session(&first, true),
                _ if !self.selected.is_empty() => {
                    self.take_chat_selection();
                    self.changes.push(Change::Selection);
                }
                _ => {}
            }
        }
        // Caches behind the Host's head, or on a dead conversation, catch up.
        // Following the panes, a new stream's `stream` event does this for
        // the chats it streams in full, and hidden ones wait for their pane.
        if self.viewport_streaming() {
            return;
        }
        let stale: Vec<(String, bool)> = self
            .conversations
            .iter()
            .filter_map(|(session, conversation)| {
                let agent = self.roster.find(session)?;
                if !conversation.conversation_id().is_empty()
                    && (!agent.conversation_id.is_empty() || self.has_chat_cursors())
                    && conversation.conversation_id() != agent.conversation_id
                {
                    Some((session.clone(), true))
                } else if conversation.latest_revision() != agent.head_revision {
                    Some((session.clone(), false))
                } else {
                    None
                }
            })
            .collect();
        for (session, tail) in stale {
            if tail {
                self.request_tail(&session, false);
            } else {
                self.request_delta(&session);
            }
        }
    }

    // ---- agent-to-agent rooms --------------------------------------------

    pub(crate) fn load_agent_conversations(&mut self) {
        if self.roster_rows.awaiting_endpoint {
            return;
        }
        if self.rooms_in_flight {
            self.rooms_dirty = true;
            return;
        }
        if self.token.is_empty() || self.rooms_unsupported {
            return;
        }
        self.rooms_in_flight = true;
        self.api.get("agent-conversations", "/agent-conversations", &[]);
    }

    pub(crate) fn schedule_agent_conversations(&mut self) {
        self.rooms_refresh += 1;
        self.after(Duration::from_millis(400), Message::RoomsDue(self.rooms_refresh));
    }

    pub(crate) fn seen_key(&self, conversation_id: &str) -> String {
        clarp_core::settings::agent_conversation_seen_key(&self.base_url, conversation_id)
    }

    pub(crate) fn seen_revision(&self, conversation_id: &str) -> i64 {
        self.settings.integer(&self.seen_key(conversation_id), 0)
    }

    pub(crate) fn mark_agent_conversation_seen(&mut self, conversation_id: &str, revision: i64) {
        if conversation_id.is_empty() || revision <= 0 {
            return;
        }
        if revision > self.seen_revision(conversation_id) {
            let key = self.seen_key(conversation_id);
            self.settings.set(&key, revision);
        }
        let mut changed = false;
        for room in &mut self.rooms {
            if room.get("conversation_id").and_then(Value::as_str) == Some(conversation_id)
                && room.get("unread").and_then(Value::as_bool) == Some(true)
            {
                room["unread"] = json!(false);
                changed = true;
            }
        }
        if changed {
            self.changes.push(Change::Rooms);
        }
    }

    pub(crate) fn apply_agent_conversations(&mut self, conversations: &[Value]) {
        let mut rooms = Vec::new();
        let mut behind = Vec::new();
        for room in conversations.iter().filter_map(Value::as_object) {
            let id = json::string(room, "conversation_id");
            if !id.starts_with("pair:") {
                continue;
            }
            let latest = room.get("latest_revision").and_then(Value::as_i64).unwrap_or(0);
            if id == self.selected {
                self.mark_agent_conversation_seen(&id, latest);
            }
            let mut room = room.clone();
            room.insert("unread".into(), json!(latest > self.seen_revision(&id)));
            room.insert("session".into(), json!(id));
            rooms.push(Value::Object(room));
            if self.conversations.get(&id).is_some_and(|c| c.latest_revision() < latest) {
                behind.push(id);
            }
        }
        for id in behind {
            self.request_delta(&id);
        }
        if self.rooms != rooms {
            self.rooms = rooms;
            self.changes.push(Change::Rooms);
        }
    }

    pub(crate) fn refresh_pair_conversations_for(&mut self, session: &str) {
        let agent_id = self.roster.find(session).map(|a| a.agent_id.clone()).unwrap_or_default();
        if !agent_id.is_empty() {
            let related: Vec<String> =
                self.conversations.keys().filter(|id| id.starts_with("pair:") && id.contains(&agent_id)).cloned().collect();
            for id in related {
                self.request_delta(&id);
            }
        }
        self.schedule_agent_conversations();
    }

}
