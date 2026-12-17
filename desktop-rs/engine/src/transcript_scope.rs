//! A saved address or peer id is enough to read offline. Replacing a
//! sign-in retires its delayed work without deleting its saved files.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};

use clarp_core::json::Object;
use clarp_core::transcript_cache::CacheWriter;

use crate::{Engine, SNAPSHOT_ACTIVE_ONLY_PATH, SNAPSHOT_PATH};

// A transcript cannot have an empty session. Give the roster a distinct
// receipt without introducing another on-disk key.
const ROSTER: &str = "";

#[derive(Default)]
pub(crate) struct TranscriptScope {
    /// Current credential fingerprint for each disk key this engine reads.
    credentials: HashMap<String, String>,
    /// A peer engine can be replaced, moved or temporarily switched off.
    history: Arc<Mutex<CacheHistory>>,
    admission: PeerAdmission,
    /// Last Forget observed before installing the provisional connection.
    started_after: u64,
    /// Rows changed by this connection before its identity was accepted.
    provisional_logs: HashSet<String>,
    pending_logs: HashSet<String>,
    // Unlike provisional replies these were earned while identified.
    // A second reconnect must not erase the first retry's obligations.
    owed_logs: HashSet<String>,
    pending_roster: Option<Object>,
    prior_logs: HashSet<String>,
    prior_snapshot: Option<u64>,
}

#[derive(Default, PartialEq, Eq)]
enum PeerAdmission {
    #[default]
    Waiting,
    Rejected,
    Identified,
    Admitted,
}

#[derive(Default)]
struct CacheHistory {
    /// Every saved peer key and any primary key that changed hands.
    keys: HashMap<String, ReusedKey>,
    generation: u64,
    forgotten: HashMap<String, u64>,
}

impl CacheHistory {
    fn forget(&mut self, keys: Vec<String>) {
        // Even a failed unlink cannot authorize a subsequent restore.
        self.generation += 1;
        for key in keys {
            self.forgotten.insert(key.clone(), self.generation);
            self.keys.insert(key, ReusedKey::default());
        }
    }
}

impl TranscriptScope {
    fn history(&self) -> std::sync::MutexGuard<'_, CacheHistory> {
        self.history.lock().expect("transcript cache history")
    }

    fn forgotten_since_connect(&self, key: &str) -> bool {
        self.history().forgotten.get(key).is_some_and(|generation| *generation > self.started_after)
    }

    pub(crate) fn withhold_preview(&mut self, session: &str) {
        self.pending_roster = None;
        self.pending_logs.remove(session);
        self.owed_logs.remove(session);
    }

    pub(crate) fn peer_rows_changed(&mut self, session: &str) {
        if self.admission != PeerAdmission::Admitted {
            self.provisional_logs.insert(session.to_owned());
        }
    }
}

#[derive(Default)]
struct ReusedKey {
    /// Switching back can still open untouched copies. A confirmed change
    /// of server at the same address invalidates that assumption.
    original: Option<String>,
    /// A submitted save is not proof the old file has been replaced.
    writes: HashMap<String, Arc<FileOwner>>,
}

struct FileOwner {
    committed: Mutex<Option<String>>,
    pending: AtomicUsize,
}

impl FileOwner {
    fn readable(&self, credential: &str) -> bool {
        // A worker updates the owner under the same staging lock as the
        // rename. Never wait on that worker or expose ambiguous bytes.
        self.pending.load(Ordering::Acquire) == 0
            && self.committed.try_lock().is_ok_and(|owner| owner.as_deref() == Some(credential))
    }
}

pub(crate) struct PendingWrite {
    file: Arc<FileOwner>,
    credential: Option<String>,
}

impl PendingWrite {
    pub(crate) fn committed(mut self) {
        *self.file.committed.lock().expect("cached transcript owner") = self.credential.take();
    }
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        // Also runs on cancellation, a size rejection or a failed rename.
        self.file.pending.fetch_sub(1, Ordering::Release);
    }
}

impl ReusedKey {
    fn writing(&mut self, session: &str, credential: &str) -> Option<PendingWrite> {
        if self.readable(credential, session) {
            return None;
        }
        let file = self.writes.entry(session.to_owned()).or_insert_with(|| Arc::new(FileOwner {
            committed: Mutex::new(self.original.clone()),
            pending: AtomicUsize::new(0),
        }));
        file.pending.fetch_add(1, Ordering::Relaxed);
        Some(PendingWrite { file: file.clone(), credential: Some(credential.to_owned()) })
    }

    fn readable(&self, credential: &str, session: &str) -> bool {
        match self.writes.get(session) {
            Some(file) => file.readable(credential),
            None => self.original.as_deref() == Some(credential),
        }
    }
}

impl Engine {
    pub(crate) fn retire_cache_work(&mut self) {
        self.prefetch.clear();
        self.drop_feedback();
        if let Some(writer) = self.cache_save_token.take() {
            writer.retire();
        }
        self.cache_save_due.clear();
        self.cache_saved_at.clear();
        self.cache_saved_version.clear();
        self.order_check.clear();
        self.catching_up.clear();
        self.roster_saved = false;
        self.transcript_scope.owed_logs.clear();
        self.transcript_scope.pending_logs.clear();
        self.transcript_scope.pending_roster = None;
        self.transcript_scope.prior_logs.clear();
        self.transcript_scope.prior_snapshot = None;
        self.retire_local_search();
    }

    pub(crate) fn suspend_cache_timers(&mut self) -> HashSet<String> {
        self.check_cache_retirement();
        let mut owed = std::mem::take(&mut self.transcript_scope.owed_logs);
        owed.extend(self.cache_save_due.drain());
        owed
    }

    pub(crate) fn remember_cache_timers(&mut self, owed: HashSet<String>) {
        self.transcript_scope.owed_logs.extend(owed);
    }

    pub(crate) fn protect_cache_timers(&self, sessions: &mut HashSet<String>) {
        sessions.extend(self.transcript_scope.owed_logs.iter().cloned());
        sessions.extend(self.transcript_scope.pending_logs.iter().cloned());
    }

    fn resume_cache_timers(&mut self) {
        if self.transcript_scope.owed_logs.is_empty() || self.cache_writer().is_none() {
            return;
        }
        for session in std::mem::take(&mut self.transcript_scope.owed_logs) {
            self.schedule_cache_save(&session);
        }
    }

    fn retire_cached_rows(&mut self) {
        self.retire_cache_work();
        self.transcript_scope.provisional_logs.clear();
        for conversation in self.conversations.values_mut() {
            conversation.retire_log();
        }
    }

    pub(crate) fn forget_cached_rows(&mut self, keys: Vec<String>) {
        self.retire_cached_rows();
        self.transcript_scope.credentials.remove(&self.cache_key);
        self.transcript_scope.history().forget(keys);
        // An online alias can still be displaying this shared server id.
        for peer in &mut self.peers.list {
            peer.engine.check_cache_retirement();
        }
    }

    /// A saved peer can read offline before start() connects. An unknown
    /// address or a repair must wait for the primary to choose its owner.
    pub(crate) fn share_peer_cache(&mut self, primary: &Engine, server_id: &str) {
        self.transcript_cache.clone_from(&primary.transcript_cache);
        self.transcript_scope.history.clone_from(&primary.transcript_scope.history);
        if !server_id.is_empty() {
            self.cache_key = format!("clarp-server:{server_id}");
            self.remember_cache_credential();
        }
    }

    fn remember_cache_credential(&mut self) {
        // Fingerprint against the actual disk key. Moving a paired Host
        // with the same token preserves all its existing receipts.
        let credential = clarp_core::artifact_summary::scope("", &self.cache_key, &self.token);
        let previous = self.transcript_scope.credentials.insert(self.cache_key.clone(), credential.clone());
        if previous.is_none() && (self.peer || self.transcript_scope.history().keys.contains_key(&self.cache_key)) {
            // A search while signed out has no disk entries to read.
            self.retire_local_search();
        }
        let original = if let Some(old) = previous.filter(|old| *old != credential) {
            self.retire_cached_rows();
            old
        } else if self.peer {
            credential
        } else {
            return;
        };
        self.transcript_scope.history().keys.entry(self.cache_key.clone()).or_insert_with(|| ReusedKey {
            original: Some(original), ..Default::default()
        });
    }

    pub(crate) fn enable_cache_saves(&mut self) {
        self.transcript_scope.prior_logs.clear();
        self.transcript_scope.prior_snapshot = None;
        if !self.peer || self.transcript_scope.credentials.contains_key(&self.cache_key) {
            self.remember_cache_credential();
        }
        if self.peer {
            self.discard_provisional_rows();
            let generation = self.transcript_scope.history().generation;
            self.transcript_scope.started_after = generation;
            // Retain the token to observe Forget through an alias, including
            // while this peer is offline. Only cache_writer permits writes.
            self.transcript_scope.admission = PeerAdmission::Waiting;
            self.transcript_scope.owed_logs.extend(self.cache_save_due.drain());
        }
        self.bind_cache_writer();
    }

    fn discard_provisional_rows(&mut self) {
        if self.transcript_scope.pending_roster.take().is_some() || self.transcript_scope.admission == PeerAdmission::Rejected {
            self.snapshot_applied = false;
            self.api.clear_conditional_etag(SNAPSHOT_PATH);
            self.api.clear_conditional_etag(SNAPSHOT_ACTIVE_ONLY_PATH);
        }
        if !self.transcript_scope.provisional_logs.is_empty() {
            self.retire_local_search();
        }
        for session in self.transcript_scope.provisional_logs.drain() {
            self.transcript_scope.pending_logs.remove(&session);
            self.order_check.remove(&session);
            self.catching_up.remove(&session);
            if let Some(chat) = self.conversations.get_mut(&session) {
                chat.retire_log();
            }
        }
    }

    pub(crate) fn reject_peer_cache(&mut self) {
        if self.peer && self.transcript_cache.is_some() {
            self.transcript_scope.admission = PeerAdmission::Rejected;
            self.discard_provisional_rows();
        }
    }

    /// Called before any other server-info observer can start new reads.
    /// A changed Host also needs a new roster, even with identical features.
    pub(crate) fn identify_transcript_cache(&mut self, previous_id: &str, id: &str) -> bool {
        self.check_cache_retirement();
        if id.is_empty() {
            if self.peer {
                self.reject_peer_cache();
                self.retire_cache_work();
                self.bind_cache_writer();
            } else if previous_id.is_empty() {
                self.resume_cache_timers();
            }
            return false;
        }
        let changed = if self.peer {
            let rejected = self.transcript_scope.admission == PeerAdmission::Rejected;
            if rejected {
                self.discard_provisional_rows();
            }
            let key = format!("clarp-server:{id}");
            // The provisional writer watched only the URL. Forget may have
            // revoked the destination while this first read was in flight.
            let initial = self.cache_key == self.base_url && (previous_id.is_empty() || previous_id == id)
                && self.conversations.is_empty() && !self.retiring_snapshot()
                && (self.transcript_cache.is_none() || !self.transcript_scope.forgotten_since_connect(&key));
            let rebind = self.cache_key != key;
            // A repeated proof on the same admitted writer keeps its timers.
            if rebind || self.transcript_scope.admission != PeerAdmission::Admitted || self.cache_save_token.is_none() {
                self.transcript_scope.admission = PeerAdmission::Identified;
            }
            if rebind {
                // With no prior identity or loaded chats, the first live
                // roster can be kept. A provisional URL never owns a save.
                let roster = if initial { self.transcript_scope.pending_roster.take() } else { None };
                self.retire_cached_rows();
                self.transcript_scope.pending_roster = roster;
                self.transcript_scope.credentials.clear();
                self.cache_key = key;
            }
            rejected || (rebind && !initial)
        } else {
            let changed = !previous_id.is_empty() && previous_id != id;
            if changed {
                self.retire_cached_rows();
                self.transcript_scope.history().keys.insert(self.cache_key.clone(), ReusedKey::default());
            }
            changed
        };
        self.bind_cache_writer();
        if changed {
            self.retire_cache_reads();
        } else if !self.peer {
            self.resume_cache_timers();
        }
        changed
    }

    /// Called only for survivors, after live repairs and duplicate removal
    /// and before opening any of the primary's panes on the new engine.
    pub(crate) fn admit_peer_cache(&mut self) {
        if self.repair_identity.is_some() || self.transcript_scope.admission != PeerAdmission::Identified {
            return;
        }
        self.check_cache_retirement();
        if !self.transcript_scope.credentials.contains_key(&self.cache_key) {
            self.remember_cache_credential();
        }
        self.transcript_scope.admission = PeerAdmission::Admitted;
        self.transcript_scope.provisional_logs.clear();
        self.resume_cache_timers();
        if let Some(roster) = self.transcript_scope.pending_roster.take()
            && let Some(writer) = self.cache_writer()
        {
            self.queue_roster_save(writer, roster);
        }
        for session in std::mem::take(&mut self.transcript_scope.pending_logs) {
            self.schedule_cache_save(&session);
        }
    }

    /// An id can change without reinstalling the API endpoint. Its reads
    /// must settle before the next fetch, as an identical snapshot GET
    /// would otherwise join the very request we are discarding.
    fn retire_cache_reads(&mut self) {
        self.transcript_scope.prior_logs.clone_from(&self.log_in_flight);
        self.retire_snapshot_read();
    }

    pub(crate) fn retire_snapshot_read(&mut self) {
        self.transcript_scope.prior_snapshot = self.snapshot_in_flight.then_some(self.snapshot_generation);
        self.snapshot_applied = false;
    }

    pub(crate) fn retiring_snapshot(&self) -> bool {
        self.transcript_scope.prior_snapshot == Some(self.snapshot_generation)
    }

    pub(crate) fn retired_cache_reply(&mut self, tag: &str) -> bool {
        if self.peer && (tag.starts_with("log-") || tag.starts_with("snapshot:")) {
            self.check_cache_retirement();
        }
        if self.retiring_snapshot()
            && tag.strip_prefix("snapshot:").and_then(|n| n.parse::<u64>().ok()) == Some(self.snapshot_generation)
        {
            self.transcript_scope.prior_snapshot = None;
            // The old response may itself have installed a validator.
            self.api.clear_conditional_etag(SNAPSHOT_PATH);
            self.api.clear_conditional_etag(SNAPSHOT_ACTIVE_ONLY_PATH);
            self.abandon_snapshot();
            self.snapshot_last = None;
            self.force_snapshot();
            return true;
        }
        if self.transcript_scope.prior_logs.is_empty() {
            return false;
        }
        let Some((_, session)) = tag.strip_prefix("log-").and_then(|tag| tag.split_once(':')) else { return false };
        if !self.transcript_scope.prior_logs.remove(session) {
            return false;
        }
        self.log_in_flight.remove(session);
        self.pending_log_mode.remove(session);
        self.outage.log_sent.remove(session);
        self.with_conversation(session, |chat| chat.set_loading(false));
        self.request_tail(session, true);
        true
    }

    fn bind_cache_writer(&mut self) {
        if let Some(cache) = &self.transcript_cache {
            self.cache_save_token.get_or_insert_with(|| Arc::new(cache.writer(&self.cache_key)));
        }
    }

    /// Forget at a different address can retire a shared server-id key.
    /// A connected alias can still write its next fresh page.
    pub(crate) fn check_cache_retirement(&mut self) {
        if self.cache_save_token.as_ref().is_some_and(|writer| writer.is_retired()) {
            self.retire_cached_rows();
            self.retire_cache_reads();
            self.bind_cache_writer();
        }
    }

    pub(crate) fn cache_writer(&mut self) -> Option<Arc<CacheWriter>> {
        self.check_cache_retirement();
        if self.peer && (self.repair_identity.is_some() || self.transcript_scope.admission != PeerAdmission::Admitted) {
            return None;
        }
        self.cache_save_token.clone()
    }

    fn waiting_for_peer_cache(&self) -> bool {
        self.peer && self.transcript_cache.is_some()
            && matches!(self.transcript_scope.admission, PeerAdmission::Waiting | PeerAdmission::Identified)
    }

    pub(crate) fn defer_peer_cache_save(&mut self, session: &str) {
        if self.waiting_for_peer_cache() {
            self.transcript_scope.pending_logs.insert(session.to_owned());
        }
    }

    pub(crate) fn cache_roster(&mut self, snapshot: &Object, changed: bool) {
        if let Some(writer) = self.cache_writer() {
            if !self.roster_saved || changed {
                self.queue_roster_save(writer, snapshot.clone());
            }
        } else if self.waiting_for_peer_cache() && (changed || self.transcript_scope.pending_roster.is_none()) {
            self.transcript_scope.pending_roster = Some(snapshot.clone());
        }
    }

    fn queue_roster_save(&mut self, writer: Arc<CacheWriter>, snapshot: Object) {
        self.roster_saved = true;
        let receipt = self.cache_receipt(ROSTER);
        let save = writer.prepare_roster_save(snapshot, move || {
            if let Some(receipt) = receipt { receipt.committed(); }
        });
        self.runtime.spawn_blocking(move || {
            if let Err(error) = save() {
                eprintln!("clarp-engine: roster cache: {error}");
            }
        });
    }

    pub(crate) fn cached_roster_readable(&self) -> bool {
        self.cache_readable(ROSTER)
    }

    pub(crate) fn restore_cached_log(&mut self, session: &str, snapshot: &Object) -> bool {
        self.restore_local_rows(session, |chat| chat.restore_cache_snapshot(snapshot))
    }

    /// Both a direct disk read and a decoded page must honour the same
    /// session ownership and provisional log rules.
    pub(crate) fn restore_local_rows(
        &mut self,
        session: &str,
        apply: impl FnOnce(&mut clarp_core::conversation::Conversation) -> bool,
    ) -> bool {
        let provisional = self.transcript_scope.provisional_logs.contains(session);
        let restored = self.with_conversation(session, apply).unwrap_or(false);
        if restored && !provisional {
            // The added rows came from an eligible offline file.
            self.transcript_scope.provisional_logs.remove(session);
        }
        restored
    }

    pub(crate) fn cache_receipt(&mut self, session: &str) -> Option<PendingWrite> {
        let mut history = self.transcript_scope.history();
        let key = history.keys.get_mut(&self.cache_key)?;
        let credential = self.transcript_scope.credentials.get(&self.cache_key)?;
        key.writing(session, credential)
    }

    pub(crate) fn cache_readable(&self, session: &str) -> bool {
        self.transcript_scope.history().keys.get(&self.cache_key).map_or(!self.peer, |key| {
            self.transcript_scope.credentials.get(&self.cache_key).is_some_and(|owner| key.readable(owner, session))
        })
    }

    /// Take the set *before* dispatch. A save that completes during the
    /// scan cannot validate older bytes the worker has already read.
    pub(crate) fn readable_cached_sessions(&self) -> (bool, HashSet<String>) {
        let history = self.transcript_scope.history();
        let Some(key) = history.keys.get(&self.cache_key) else { return (!self.peer, HashSet::new()) };
        let Some(owner) = self.transcript_scope.credentials.get(&self.cache_key) else { return (false, HashSet::new()) };
        let original = key.original.as_ref() == Some(owner);
        let exceptions = key.writes.keys().filter(|s| s.as_str() != ROSTER && key.readable(owner, s) != original).cloned().collect();
        (original, exceptions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_or_late_proposal_preserves_the_last_committed_owner() {
        let mut key = ReusedKey { original: Some("original".into()), ..Default::default() };
        assert!(key.writing("chat", "original").is_none());
        let first = key.writing("chat", "second").unwrap();
        assert!(!key.readable("original", "chat"));
        assert!(!key.readable("second", "chat"));
        assert!(key.readable("original", "other"));
        drop(first);
        assert!(key.readable("original", "chat"));
        let late = key.writing("chat", "second").unwrap();
        let committed = key.writing("chat", "third").unwrap();
        committed.committed();
        assert!(!key.readable("third", "chat"));
        drop(late);
        assert!(key.readable("third", "chat"));
        assert!(!key.readable("second", "chat"));
        assert!(!key.readable("original", "chat"));
        drop(key.writing("chat", "original").unwrap());
        assert!(key.readable("third", "chat"));
        key.writing("chat", "original").unwrap().committed();
        assert!(key.readable("original", "chat"));
        assert!(!key.readable("third", "chat"));
    }
}
