use std::collections::HashSet;

use clarp_core::protocol::{Agent, display_name};
use clarp_net::by_agent;

use crate::{Change, Engine, Message};

impl Engine {
    /// Applies everything that arrived since the last pump. That is never the
    /// doing of the agent whose command is carried out meanwhile: what goes on
    /// here for an agent was kept as an agent's.
    pub fn pump(&mut self) -> Vec<Change> {
        by_agent::acting(false, || self.take_in())
    }

    fn take_in(&mut self) -> Vec<Change> {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Edge(update) => self.edge_update(update),
                Message::Provider(update) => self.provider_update(update),
                Message::Reply(scope, reply) => {
                    // An earlier item in this very pump can replace the
                    // endpoint. Check each answer before any observer runs.
                    if scope == self.api.reply_scope() {
                        self.handle_reply(reply);
                    }
                }
                Message::Sse(generation, scope, signal) => {
                    // The stream has already advanced its cursor for a queued
                    // event. Preserve it on an ordinary retry, never on re-pair.
                    let current = generation == self.api.media_generation();
                    let live = if current {
                        self.sse.running() || matches!(signal, clarp_net::SseSignal::Connected(false))
                    } else {
                        matches!(signal, clarp_net::SseSignal::Event(_))
                    };
                    if live && scope == self.api.scope() {
                        self.handle_sse(signal);
                    }
                }
                Message::Credential { base, token, generation } => {
                    self.finish_primary_lookup(&base, generation, &token);
                    if generation == self.api.media_generation() {
                        self.credential_looked_up(&base, token);
                    }
                }
                Message::RoomsDue(generation) => {
                    if generation == self.rooms_refresh {
                        self.load_agent_conversations();
                    }
                }
                Message::SnapshotDue(generation) => {
                    if generation != self.api.media_generation() {
                        continue;
                    }
                    self.snapshot_scheduled = false;
                    if self.connection_state != "pairing" {
                        if (!self.connected && self.outage_active())
                            || (self.outage_active() && self.viewport_streaming() && self.live.viewport.stream_id.is_none())
                        {
                            self.snapshot_dirty = true;
                        } else {
                            self.request_snapshot();
                        }
                    }
                }
                Message::SnapshotRetryDue(token) => self.snapshot_retry_due(token),
                Message::DeliveryDue { session, client_id, token } => self.delivery_timed_out(&session, &client_id, token),
                Message::DraftsDue(token) => self.drafts_due(token),
                Message::PanesWritten(result) => self.panes_written(result),
                Message::Narrator(timer) => self.narrator_due(timer),
                Message::ControlStored => {},
                Message::CredentialStored { base, generation, result } => self.credential_stored(&base, generation, result),
                Message::CredentialRemoved { base, generation, result } => self.credential_removed(&base, generation, result),
                Message::CreatedAgentDue(session) => self.created_agent_due(&session),
                Message::SharedFile { tag, file } => self.shared_file(&tag, file),
                Message::UpdatesDue => self.updates_due(),
                Message::UpdatesFeedDue(feed) => self.updates_feed_due(feed),
                Message::IntentionsDue => self.intentions_due(),
                Message::SignInReadDue(backend) => self.sign_in_read_due(&backend),
                Message::PortraitRetry(tag) => self.retry_portrait(&tag),
                Message::PortraitsCached(cached) => cached.into_iter().for_each(|c| self.portrait_cached(c)),
                Message::CacheSaveDue { session, token } => self.cache_save_due(&session, token),
                Message::SearchCache { read, chats } => self.search_cache_read(read, chats),
                Message::Prefetched(session, ticket, loaded) => self.prefetched(&session, ticket, loaded),
                Message::ExpirePrefetch(session, ticket) => self.prefetch.expire(&session, ticket),
                Message::FormEventsDue { key, token } => self.form_events_due(&key, token),
                Message::PeerCredential { base, token, generation } => self.peer_credential(&base, token, generation),
                Message::PeersDue(generation) => self.peers_due(generation),
                Message::OutageGraceDue(epoch) => self.outage_grace_due(epoch),
                Message::HostUpdatePollDue(due) => self.host_update_poll_due(due),
                Message::ServerInfoRetryDue(attempt) => self.server_info_retry_due(attempt),
                Message::LogRetryDue { session, token } => self.log_retry_due(&session, token),
                Message::LiveRetryDue { session, generation } => self.live_retry_due(&session, generation),
                Message::ChatReadRetryDue(scope) => self.chat_read_retry_due(&scope),
                Message::NotificationFeaturesDue(generation) => self.retry_notification_features(generation),
                Message::HostProbeDue { url, generation } => self.host_probe_due(&url, generation),
                Message::HostProbed { url, generation, probe } => self.host_probed(&url, generation, probe),
                Message::HostBackOnlineDue { url, generation } => self.host_back_online_due(&url, generation),
            }
        }
        // What the Host said of a chat's view (#702): the primary keeps it.
        if !self.peer {
            let outcomes = self.take_chat_view_outcomes();
            self.settle_chat_views(outcomes);
        }
        // What the panes show, told to the Host once per pump (#905).
        self.sync_viewport();
        self.pump_peers();
        self.settle_branches();
        self.watch_hosts();
        let changes = std::mem::take(&mut self.changes);
        dedup_changes(changes)
    }

}

impl Engine {
    /// Writes what waits in memory (drafts, the pane layout) and stops the
    /// event stream; for a window that exits without dropping the engine.
    pub fn shutdown(&mut self) {
        self.cancel_all_focus();
        self.api.discard_host_bytes();
        self.avatars.abandon_requests();
        self.sse.stop();
        self.flush_drafts();
        self.flush_panes();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // A cancelled repair or discarded alias may share its disk key
        // with a surviving peer. Revoke only this engine's queued work.
        if self.peer && let Some(writer) = &self.cache_save_token {
            writer.retire();
        }
        // A removed peer shares the primary runtime. Its socket tasks can
        // outlive the last UI route to the peer unless detached here.
        self.cancel_all_focus();
        self.api.discard_host_bytes();
        self.reset_transcript_images();
        self.retire_form_events();
        self.sse.stop();
        self.flush_drafts();
        self.flush_panes();
    }
}

/// The name a roster row shows.
pub fn agent_name(agent: &Agent) -> &str {
    display_name(agent)
}

#[inline]
fn take_bit(mask: &mut u64, bit: u32) -> bool {
    let flag = 1u64 << bit;
    let fresh = (*mask & flag) == 0;
    *mask |= flag;
    fresh
}

/// Deduplicates a pump's changes while preserving order and keeping every
/// `Change::Notification`, without `Debug`-formatting every variant.
fn dedup_changes(mut changes: Vec<Change>) -> Vec<Change> {
    if changes.len() <= 1 {
        return changes;
    }
    let mut unit_mask: u64 = 0;
    let mut keyed: HashSet<(u8, String)> = HashSet::new();
    let mut out: Vec<Change> = Vec::with_capacity(changes.len());
    for change in changes.drain(..) {
        let keep = match &change {
            Change::Notification(_) => true,
            Change::Connection => take_bit(&mut unit_mask, 0),
            Change::HostDown => take_bit(&mut unit_mask, 1),
            Change::ServerInfo => take_bit(&mut unit_mask, 2),
            Change::Hosts => take_bit(&mut unit_mask, 3),
            Change::Roster => take_bit(&mut unit_mask, 4),
            Change::Archive => take_bit(&mut unit_mask, 5),
            Change::Rooms => take_bit(&mut unit_mask, 6),
            Change::Selection => take_bit(&mut unit_mask, 7),
            Change::Sending => take_bit(&mut unit_mask, 8),
            Change::Error => take_bit(&mut unit_mask, 9),
            Change::Preferences => take_bit(&mut unit_mask, 10),
            Change::Panes => take_bit(&mut unit_mask, 11),
            Change::Narrator => take_bit(&mut unit_mask, 12),
            Change::Silence => take_bit(&mut unit_mask, 13),
            Change::Endpoint => take_bit(&mut unit_mask, 14),
            Change::HostStatus => take_bit(&mut unit_mask, 15),
            Change::HostUpdate => take_bit(&mut unit_mask, 33),
            Change::NotificationSettings => take_bit(&mut unit_mask, 16),
            Change::Launch => take_bit(&mut unit_mask, 17),
            Change::LaunchPoolEmpty => take_bit(&mut unit_mask, 18),
            Change::Updates => take_bit(&mut unit_mask, 19),
            Change::Processes => take_bit(&mut unit_mask, 20),
            Change::PlaybackProgress => take_bit(&mut unit_mask, 40),
            Change::Intentions => take_bit(&mut unit_mask, 30),
            Change::Modules => take_bit(&mut unit_mask, 34),
            Change::PulseLab => take_bit(&mut unit_mask, 35),
            Change::Provider => take_bit(&mut unit_mask, 36),
            Change::Dashboards => take_bit(&mut unit_mask, 31),
            Change::LoadedSkills => take_bit(&mut unit_mask, 32),
            Change::Profile => take_bit(&mut unit_mask, 22),
            Change::Voices => take_bit(&mut unit_mask, 23),
            Change::Media => take_bit(&mut unit_mask, 24),
            Change::Publications => take_bit(&mut unit_mask, 25),
            Change::Orchestrator => take_bit(&mut unit_mask, 26),
            Change::Avatars => take_bit(&mut unit_mask, 27),
            Change::Search => take_bit(&mut unit_mask, 28),
            Change::RosterFreshness => take_bit(&mut unit_mask, 29),
            Change::PeerRepaired(s) => keyed.insert((0, s.clone())),
            Change::Conversation(s) => keyed.insert((1, s.clone())),
            Change::HistoryRead(s) => keyed.insert((11, s.clone())),
            Change::Live(s) => keyed.insert((2, s.clone())),
            Change::Composer(s) => keyed.insert((3, s.clone())),
            Change::ChatCreated(s) => keyed.insert((10, s.clone())),
            Change::AgentMutated(s) => keyed.insert((4, s.clone())),
            Change::Queue(s) => keyed.insert((5, s.clone())),
            Change::AssignmentSucceeded(s) => keyed.insert((6, s.clone())),
            Change::Stopped(s) => keyed.insert((7, s.clone())),
            Change::AssignmentRequested { session, automatic } => {
                keyed.insert((if *automatic { 8 } else { 9 }, session.clone()))
            }
            Change::NotificationRead(..) | Change::Clips(_) => !out.iter().any(|prev| prev == &change),
        };
        if keep {
            out.push(change);
        }
    }
    out
}
