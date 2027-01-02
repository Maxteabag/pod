//! Schedule Updates list reads and artifact fetches for the owning Host.

use clarp_core::versions::version_path;

use super::*;

impl Engine {
    /// The user asked (opened Updates, Refresh, an action's reply): all
    /// three lists reload now, past any interval.
    pub fn load_updates(&mut self) {
        self.peers_load_updates(true);
        self.updates.error.clear();
        for feed in Feed::ALL {
            self.request_list(feed, true);
        }
        self.changes.push(Change::Updates);
    }

    /// Loads or refreshes the cross-agent artifacts feed for the global
    /// Artifacts Library surface (even if the optional Updates module is off).
    pub fn load_artifacts_library(&mut self) {
        if self.needs_artifacts_and_attention_feed() {
            self.load_updates();
            return;
        }
        for peer in &mut self.peers.list {
            peer.engine.load_artifacts_library();
        }
        self.request_library();
    }

    pub(super) fn request_library(&mut self) {
        self.updates.error.clear();
        let ready = self.artifact_identity_ready();
        let state = self.updates.feed(Feed::Artifacts);
        if !ready || state.pending {
            state.owed = state.owed.max(Owed::User);
            return;
        }
        self.start_list(Feed::Artifacts, Instant::now());
    }

    /// The open surface's timer: each list reloads when its interval allows.
    /// Skips while disconnected or in an outage so periodic timers never spin
    /// redundant list fetches against an unreachable Host.
    pub fn poll_updates(&mut self) {
        self.peers_load_updates(false);
        if !self.connected || self.outage_active() {
            return;
        }
        for feed in Feed::ALL {
            self.request_list(feed, false);
        }
    }

    /// The user opened the processes: the job list now, not the others.
    pub fn load_background_jobs(&mut self) {
        self.request_list(Feed::Jobs, true);
    }

    /// The least time between event-driven reloads (tests shorten it).
    pub fn set_update_intervals(&mut self, intervals: Intervals) {
        self.updates.intervals = intervals;
    }

    /// Reads one artifact (`GET /artifacts/<id>`) into the list: an event
    /// named it, or (with a summary list) its content is needed to open it.
    pub fn fetch_artifact(&mut self, artifact_id: &str) {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.fetch_local_artifact(artifact_id));
        self.fetch_local_artifact(artifact_id);
    }

    pub(super) fn has_native_row(&self, id: &str) -> bool {
        self.updates.artifacts.iter().any(|a| a["artifact_id"] == id && a["type"] == "native_ui")
    }

    /// An event and its trailing read belong to the connection that received it.
    pub(crate) fn fetch_local_artifact(&mut self, artifact_id: &str) {
        let checking_discard = self.updates.discards.get(artifact_id).is_some_and(|d| d.tag.is_none());
        if artifact_id.is_empty() || !self.artifact_identity_ready()
            || (!checking_discard && !self.needs_artifacts_and_attention_feed()
                && !self.watches_media(artifact_id) && !self.holds_publication_artifact(artifact_id)
                && !self.has_native_row(artifact_id))
        {
            return;
        }
        // A summary list's big form: its next list says what changed.
        if !checking_discard && self.artifact_summary_defers(artifact_id) {
            self.request_list(Feed::Artifacts, false);
            return;
        }
        if let Some(read) = self.updates.items_pending.get_mut(artifact_id) {
            read.again = true;
            return;
        }
        self.read_artifact_item(artifact_id);
    }

    /// Explicit playback by ID can target an item outside the library page.
    /// Reuse the normal Host-scoped read, including its revision checks. The
    /// caller must still mount a verified media card after the read completes.
    pub fn request_playback_artifact(&mut self, artifact_id: &str) {
        if self.artifact_identity_ready() && !artifact_id.is_empty() && !only_here(artifact_id)
            && !self.playback_artifact_pending(artifact_id)
        {
            self.read_artifact_item(artifact_id);
        }
    }

    pub fn playback_artifact_pending(&self, artifact_id: &str) -> bool {
        self.updates.items_pending.contains_key(artifact_id)
    }

    fn read_artifact_item(&mut self, artifact_id: &str) {
        let tag = self.updates.next_artifact_tag("artifact-item", artifact_id);
        let path = update_feeds::artifact_item_path(artifact_id, !self.updates.plain_artifacts);
        self.api.get_with_timeout(&tag, &path, UPDATES_TIMEOUT);
        self.updates.items_pending.insert(artifact_id.to_owned(), ItemRead { tag, again: false, item: None });
    }

    /// The same read goes on with who wrote this version.
    pub(super) fn ask_who_wrote(&mut self, item: Value, number: u64, again: bool) {
        let artifact_id = item["artifact_id"].as_str().unwrap_or_default().to_owned();
        let tag = self.updates.next_artifact_tag("artifact-item", &artifact_id);
        self.api.get_with_timeout(&tag, &version_path(&artifact_id, number), UPDATES_TIMEOUT);
        self.updates.items_pending.insert(artifact_id, ItemRead { tag, again, item: Some(item) });
    }

    /// `user`: now, past the interval; otherwise an event's, at most once
    /// per interval with one trailing reload.
    pub(crate) fn request_list(&mut self, feed: Feed, user: bool) {
        if matches!(feed, Feed::Attention | Feed::Artifacts) && !self.needs_artifacts_and_attention_feed() {
            // An automatic poll must not cancel a queued manual library refresh.
            let state = self.updates.feed(feed);
            if feed != Feed::Artifacts || state.owed != Owed::User {
                state.owed = Owed::Nothing;
            }
            return;
        }
        let interval = self.updates.interval(feed);
        let state = self.updates.feed(feed);
        if state.pending {
            state.owed = state.owed.max(if user { Owed::User } else { Owed::Event });
            return;
        }
        let now = Instant::now();
        if !user {
            let throttle = state.throttle.get_or_insert_with(|| Throttle::new(interval));
            throttle.set_interval(interval);
            match throttle.request(now) {
                Gate::Now => {}
                Gate::After(delay) => return self.after(delay, Message::UpdatesFeedDue(feed)),
                Gate::Armed => return,
            }
        }
        self.start_list(feed, now);
    }

    pub(crate) fn start_list(&mut self, feed: Feed, now: Instant) {
        let interval = self.updates.interval(feed);
        if !self.artifact_identity_ready() {
            return;
        }
        let epoch = self.updates.host_epoch;
        let state = self.updates.feed(feed);
        let resumed = !state.pending && state.owed != Owed::Nothing;
        state.pending = true;
        state.owed = Owed::Nothing;
        state.generation += 1;
        state.throttle.get_or_insert_with(|| Throttle::new(interval)).started(now);
        let tag = format!("updates:{}:{}:{epoch}", feed.name(), state.generation);
        let path = match feed {
            Feed::Attention => "/attention?decision_format=2".to_owned(),
            Feed::Jobs => "/background-jobs".to_owned(),
            Feed::Artifacts => {
                self.refresh_artifact_libraries();
                self.updates.item_overrides.clear();
                let plain = update_feeds::artifact_list_path(!self.updates.plain_artifacts);
                self.artifact_list_path(&tag, &plain)
            }
        };
        self.changes.push(Change::Updates);
        if feed == Feed::Artifacts {
            // A retired reply can have populated the validator without
            // its rows ever reaching this engine.
            if resumed {
                self.api.clear_conditional_etag(&path);
            }
            self.api.get_if_modified_with_timeout(&tag, &path, UPDATES_TIMEOUT);
        } else {
            self.api.get_with_timeout(&tag, &path, UPDATES_TIMEOUT);
        }
    }

    /// A list's trailing reload is due.
    pub(crate) fn updates_feed_due(&mut self, feed: Feed) {
        let owed = self.updates.feed(feed).throttle.as_mut().is_some_and(Throttle::fire);
        if owed && self.connected {
            self.request_list(feed, false);
        }
    }
}
