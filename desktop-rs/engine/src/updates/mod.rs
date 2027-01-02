//! The Updates surface (the Qt controller's attention items, background
//! jobs and update artifacts): what needs the user, what runs in the
//! background and what agents produced. Loaded on demand, a moment after the
//! event stream connects, and again whenever the Host says one changed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use clarp_core::jobs::JobTracker;
use clarp_core::json::Object;
use clarp_core::update_feeds::{self, Gate, Intervals, Throttle};
use serde_json::{Value, json};

use crate::shared_rows::only_here;
use crate::{Change, Engine, MediaPairing, Message};
use clarp_core::tr;

/// Memory bounds for transient Updates panel maps so long-running desktop
/// sessions never retain unbounded artifact payloads or job log tails.
const MAX_ARTIFACT_BYTES_ENTRIES: usize = 16;
const MAX_ARTIFACT_BYTES_TOTAL: usize = 16 << 20;
const MAX_JOB_DETAILS_ENTRIES: usize = 32;
const MAX_STATUS_ENTRIES: usize = 256;

mod artifact_media;
mod libraries;
pub(crate) mod playback_progress;
mod refresh;

// i18n-screen: updates

/// Attention, jobs and artifacts follow the sidebar instead of competing
/// with it for the Host on a cold start.
pub const FIRST_UPDATES_DELAY: Duration = Duration::from_millis(1500);

/// One reload is in flight at a time, so a reply that never comes would hold
/// every later one back: each request gives up after this.
pub const UPDATES_TIMEOUT: Duration = Duration::from_secs(60);

/// One of the three lists the surface shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feed {
    Attention,
    Jobs,
    Artifacts,
}

impl Feed {
    const ALL: [Feed; 3] = [Feed::Attention, Feed::Jobs, Feed::Artifacts];

    fn name(self) -> &'static str {
        match self {
            Feed::Attention => "attention",
            Feed::Jobs => "jobs",
            Feed::Artifacts => "artifacts",
        }
    }

    fn named(name: &str) -> Option<Feed> {
        Feed::ALL.into_iter().find(|feed| feed.name() == name)
    }
}

/// A reload asked for while one was in flight, run when it ends.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Owed {
    #[default]
    Nothing,
    /// By an event: it waits out the list's interval.
    Event,
    /// By the user: at once.
    User,
}

/// One list's reloads: one in flight at a time, event-driven ones at most
/// once per interval with a trailing one so the list ends up current.
#[derive(Default)]
struct FeedState {
    pending: bool,
    /// Replies tagged with an older one are dropped.
    generation: u64,
    owed: Owed,
    throttle: Option<Throttle>,
}

struct ArtifactStatus {
    text: String,
    tone: StatusTone,
    // Only progress for an epoch-tagged write loses its completion on reconnect.
    awaiting_reply: bool,
}

struct SnoozeWrite {
    artifact_id: String,
    revision: i64,
    until: Option<i64>,
}

struct ItemRead {
    tag: String,
    again: bool,
    /// It is read, and who wrote it is asked now.
    item: Option<Value>,
}

/// A lost receipt leaves only the original Host scope. Reconcile by GET.
struct Discard {
    scope: String,
    tag: Option<String>,
}

#[derive(Default)]
pub(crate) struct Updates {
    /// Fences queued replies even when the same endpoint is reinstalled.
    host_epoch: u64,
    changed_host: bool,
    attention_items: Vec<Value>,
    decision_recordings: HashMap<String, String>,
    recording_reads: HashMap<String, String>,
    snoozed_items: Vec<Value>,
    snooze_writes: HashMap<String, SnoozeWrite>,
    snooze_error: String,
    background_jobs: Vec<Value>,
    /// Why the newest read of the jobs failed; empty once one goes well.
    jobs_error: String,
    artifacts: Vec<Value>,
    libraries: libraries::Libraries,
    media: Option<media::Watch>,
    /// Attention, jobs, artifacts (`Feed` order). A busy fleet's events
    /// used to reload all three each (2026-10-09: 36 a minute, a 9.8 MB
    /// artifact list apiece; 2026-10-13: 492 lists of 1-8 MB in two days).
    feeds: [FeedState; 3],
    intervals: Intervals,
    /// The Host refused `representation=flat-v1` (400): ask in full.
    plain_artifacts: bool,
    next_item: u64,
    /// Reads interrupted by endpoint replacement, resumed once after identification.
    items_owed: HashSet<String>,
    /// One read per local artifact. A removal retires its exact request,
    /// even if a new event starts another read for the same ID.
    items_pending: HashMap<String, ItemRead>,
    discards: HashMap<String, Discard>,
    reload_library: bool,
    /// Keep the previous rows read-only until server-info has identified
    /// the connection that would receive their commands.
    pub(crate) identifying: bool,
    /// Items read while the whole list was in flight: the list may predate
    /// them, so they are applied again on top of it.
    item_overrides: std::collections::HashMap<String, Option<Value>>,
    /// How many items the last whole list held (at least the limit asked
    /// for): a patched list never grows past it.
    artifact_cap: usize,
    error: String,
    /// Chat answers on their way to being artifacts, each message id by the
    /// ticket of its save, and those the Host has saved that the window has
    /// not said yet.
    pub(crate) saving_answers: HashMap<String, String>,
    saved_answers: Vec<SavedAnswer>,
    /// `decision:<id>` or `job:<id>` while in flight, each with the artifact its status is on.
    pending_actions: HashMap<String, String>,
    jobs: JobTracker,
    /// Bumped whenever the job tracker changes (Qt `processRevision`).
    process_revision: u64,
    /// artifact id -> how its latest answer (a form's, a decision's) went,
    /// and the tone the card draws it in.
    artifact_status: std::collections::HashMap<String, ArtifactStatus>,
    artifact_status_order: VecDeque<String>,
    /// "purpose:artifact" -> the bytes fetched for it, or why not.
    artifact_bytes: std::collections::HashMap<String, Result<Vec<u8>, String>>,
    artifact_bytes_order: VecDeque<String>,
    artifact_bytes_total: usize,
    /// job id -> its latest `GET /background-jobs/<id>` (timeline, log
    /// tail), or why it could not be read.
    job_details: std::collections::HashMap<String, Result<Object, String>>,
    job_details_order: VecDeque<String>,
    /// Bumped whenever `attention_items` or `artifacts` actually change, so
    /// multi-host merging skips deep-cloning unchanged lists.
    data_version: u64,
    /// Number of `GET /artifacts` refreshes satisfied by HTTP 304 Not Modified
    /// without re-decoding or diffing the list.
    artifacts_not_modified: u64,
    /// job id -> how its latest stop went ("Stopping…", "Stopped", "Not
    /// stopped: …").
    job_outcomes: std::collections::HashMap<String, String>,
    job_outcomes_order: VecDeque<String>,
}

impl Updates {
    /// The epoch fences a replacement endpoint. The serial also fences a
    /// deleted and recreated ID within one connection, including IDs with ':'.
    fn next_artifact_tag(&mut self, kind: &str, id: &str) -> String {
        self.next_item += 1;
        format!("{kind}:{}-{}:{id}", self.host_epoch, self.next_item)
    }

    fn take_item<'a>(&mut self, tag: &'a str) -> Option<(&'a str, ItemRead)> {
        let (_, id) = tag.strip_prefix("artifact-item:")?.split_once(':')?;
        if self.items_pending.get(id)?.tag != tag {
            return None;
        }
        Some((id, self.items_pending.remove(id)?))
    }

    fn discard_pending(&self, id: &str) -> bool {
        self.discards.get(id).is_some_and(|discard| discard.tag.is_some())
    }

    fn take_discard<'a>(&mut self, tag: &'a str) -> Option<&'a str> {
        let (_, id) = tag.strip_prefix("artifact-discard:")?.split_once(':')?;
        if self.discards.get(id)?.tag.as_deref() != Some(tag) {
            return None;
        }
        self.discards.remove(id);
        Some(id)
    }

    fn put_artifact_status(&mut self, key: String, (text, tone): (String, StatusTone)) {
        self.record_status(key, ArtifactStatus { text, tone, awaiting_reply: false });
    }

    fn pending_artifact_status(&mut self, id: &str, text: String) {
        self.record_status(id.to_owned(), ArtifactStatus { text, tone: StatusTone::Plain, awaiting_reply: true });
    }

    fn record_status(&mut self, key: String, value: ArtifactStatus) {
        if self.artifact_status.insert(key.clone(), value).is_none() {
            self.artifact_status_order.push_back(key);
        }
        while self.artifact_status.len() > MAX_STATUS_ENTRIES {
            let Some(oldest) = self.artifact_status_order.pop_front() else { break };
            self.artifact_status.remove(&oldest);
        }
    }

    fn remove_artifact_status(&mut self, key: &str) {
        if self.artifact_status.remove(key).is_some() {
            self.artifact_status_order.retain(|k| k != key);
        }
    }

    fn put_job_outcome(&mut self, key: String, value: String) {
        if self.job_outcomes.insert(key.clone(), value).is_none() {
            self.job_outcomes_order.push_back(key);
        }
        while self.job_outcomes.len() > MAX_STATUS_ENTRIES {
            let Some(oldest) = self.job_outcomes_order.pop_front() else { break };
            self.job_outcomes.remove(&oldest);
        }
    }

    fn put_job_detail(&mut self, key: String, value: Result<Object, String>) {
        self.job_details_order.retain(|k| k != &key);
        self.job_details_order.push_back(key.clone());
        self.job_details.insert(key, value);
        while self.job_details.len() > MAX_JOB_DETAILS_ENTRIES {
            let Some(oldest) = self.job_details_order.pop_front() else { break };
            self.job_details.remove(&oldest);
        }
    }

    fn put_artifact_bytes(&mut self, key: String, value: Result<Vec<u8>, String>) {
        let len = value.as_ref().map_or(0, Vec::len);
        if let Some(prev) = self.artifact_bytes.remove(&key) {
            self.artifact_bytes_total = self.artifact_bytes_total.saturating_sub(prev.as_ref().map_or(0, Vec::len));
            self.artifact_bytes_order.retain(|k| k != &key);
        }
        while !self.artifact_bytes.is_empty()
            && (self.artifact_bytes.len() >= MAX_ARTIFACT_BYTES_ENTRIES
                || self.artifact_bytes_total.saturating_add(len) > MAX_ARTIFACT_BYTES_TOTAL)
        {
            let Some(oldest) = self.artifact_bytes_order.pop_front() else { break };
            if let Some(evicted) = self.artifact_bytes.remove(&oldest) {
                self.artifact_bytes_total = self.artifact_bytes_total.saturating_sub(evicted.as_ref().map_or(0, Vec::len));
            }
        }
        self.artifact_bytes_total = self.artifact_bytes_total.saturating_add(len);
        self.artifact_bytes_order.push_back(key.clone());
        self.artifact_bytes.insert(key, value);
    }

    fn take_artifact_bytes(&mut self, key: &str) -> Option<Result<Vec<u8>, String>> {
        let value = self.artifact_bytes.remove(key)?;
        self.artifact_bytes_total = self.artifact_bytes_total.saturating_sub(value.as_ref().map_or(0, Vec::len));
        self.artifact_bytes_order.retain(|k| k != key);
        Some(value)
    }

    pub(crate) fn initial_host(&self) -> bool {
        !self.changed_host
    }

    /// Called by reset_native_host. Drop all Host-bound state together,
    /// including bytes and watch handles that can outlive the list.
    pub(crate) fn forget_artifacts(&mut self) {
        *self = Self {
            host_epoch: self.host_epoch + 1,
            changed_host: true,
            data_version: self.data_version + 1,
            process_revision: self.process_revision + 1,
            intervals: self.intervals,
            ..Default::default()
        };
    }

    /// A replaced endpoint drops its outstanding reads. Keep only the
    /// demand for them until the same Host and credential answer again.
    pub(crate) fn retire_reads(&mut self) -> bool {
        self.media = None;
        self.host_epoch += 1;
        self.recording_reads.clear();
        self.decision_recordings.clear();
        self.libraries.retire();
        self.retire_snoozes();
        // A stale reply can no longer release the card. Refresh the list
        // after verification, but never replay a discard or an answer.
        let mut interrupted = false;
        for discard in self.discards.values_mut() {
            interrupted |= discard.tag.take().is_some();
        }
        let statuses = self.artifact_status.len();
        self.artifact_status.retain(|_, status| !status.awaiting_reply);
        let retired_writes = statuses != self.artifact_status.len() || interrupted;
        if retired_writes {
            self.artifact_status_order.retain(|key| self.artifact_status.contains_key(key));
            self.feed(Feed::Artifacts).owed = Owed::User;
        }
        let unanswered = std::mem::take(&mut self.pending_actions);
        let retired_writes = retired_writes || !unanswered.is_empty();
        for (action, artifact) in unanswered {
            // i18n: an action whose answer was lost with the connection
            let interrupted = tr!("Connection interrupted. Check the result before retrying.");
            if let Some(job) = action.strip_prefix("job:") {
                self.put_job_outcome(job.to_owned(), interrupted);
                self.feed(Feed::Jobs).owed = Owed::User;
                continue;
            }
            if !artifact.is_empty() {
                self.put_artifact_status(artifact, (interrupted, StatusTone::Danger));
            }
            self.feed(Feed::Attention).owed = Owed::User;
            self.feed(Feed::Artifacts).owed = Owed::User;
        }
        for state in &mut self.feeds {
            if std::mem::take(&mut state.pending) || state.throttle.as_mut().is_some_and(Throttle::fire) {
                state.owed = Owed::User;
            }
            state.throttle = None;
        }
        self.plain_artifacts = false;
        self.items_owed.extend(self.items_pending.drain().map(|(id, _)| id));
        self.item_overrides.clear();
        retired_writes
    }

    fn artifact_tag(&self, tag: &str) -> String {
        format!("artifact-scope:{}:{tag}", self.host_epoch)
    }

    pub(crate) fn clear_transient_caches(&mut self) {
        self.artifact_bytes.clear();
        self.artifact_bytes_order.clear();
        self.artifact_bytes_total = 0;
        self.job_details.clear();
        self.job_details_order.clear();
        self.artifact_status.clear();
        self.artifact_status_order.clear();
        self.job_outcomes.clear();
        self.job_outcomes_order.clear();
    }
    pub(crate) fn attention(&self) -> &[Value] {
        &self.attention_items
    }

    pub(crate) fn snoozed(&self) -> &[Value] {
        &self.snoozed_items
    }

    pub(crate) fn artifacts(&self) -> &[Value] {
        &self.artifacts
    }

    pub(crate) fn artifacts_mut(&mut self) -> &mut Vec<Value> {
        self.data_version += 1;
        &mut self.artifacts
    }

    pub(crate) fn data_version(&self) -> u64 {
        self.data_version
    }

    fn feed(&mut self, feed: Feed) -> &mut FeedState {
        &mut self.feeds[feed as usize]
    }

    fn interval(&self, feed: Feed) -> Duration {
        match feed {
            Feed::Attention => self.intervals.attention,
            Feed::Jobs => self.intervals.jobs,
            Feed::Artifacts => self.intervals.artifacts,
        }
    }
}

pub(crate) type ImageResult = Result<Vec<u8>, (String, u16)>;

/// The connection and request that fetched a transcript image.
pub struct TranscriptImageRequest {
    session: String,
    pairing: MediaPairing,
    tag: String,
}

impl TranscriptImageRequest {
    pub(crate) fn new(session: &str, pairing: MediaPairing, tag: String) -> Self {
        Self { session: session.to_owned(), pairing, tag }
    }
}

pub enum TranscriptImageReply {
    Pending,
    Received(Result<Vec<u8>, String>),
    Abandoned,
}

/// How a card's status line reads: plain, a failure or a success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusTone {
    #[default]
    Plain,
    Danger,
    Success,
}

impl StatusTone {
    /// The name the card's `status-tone` takes.
    pub fn name(self) -> &'static str {
        match self {
            StatusTone::Plain => "",
            StatusTone::Danger => "danger",
            StatusTone::Success => "success",
        }
    }
}

impl Engine {
    // ---- queries ---------------------------------------------------------

    /// Every listed Host's, each naming its Host, with peers listed.
    pub fn attention_items(&self) -> &[Value] {
        self.merged_attention().unwrap_or(&self.updates.attention_items)
    }
    pub fn snoozed_decisions(&self) -> &[Value] {
        self.merged_snoozed().unwrap_or(&self.updates.snoozed_items)
    }

    /// The nav rail's Updates badge.
    pub fn attention_count(&self) -> usize {
        self.attention_items().len()
    }
    /// Why the jobs could not be read, or empty: a failed read is not the
    /// same as a computer that runs nothing.
    pub fn background_jobs_error(&self) -> &str {
        &self.updates.jobs_error
    }

    pub fn background_jobs(&self) -> &[Value] {
        &self.updates.background_jobs
    }
    pub fn update_artifacts(&self) -> &[Value] {
        self.merged_artifacts().unwrap_or(&self.updates.artifacts)
    }
    /// One of the three lists is still loading.
    pub fn updates_loading(&self) -> bool {
        self.updates.feeds.iter().any(|feed| feed.pending)
    }
    pub fn updates_error(&self) -> &str {
        if !self.updates.error.is_empty() {
            return &self.updates.error;
        }
        std::iter::once(self)
            .chain(self.peers.list.iter().filter(|peer| !peer.server_id.is_empty()).map(|peer| &*peer.engine))
            .map(|engine| engine.updates.snooze_error.as_str())
            .find(|error| !error.is_empty())
            .unwrap_or_default()
    }
    pub fn process_revision(&self) -> u64 {
        self.updates.process_revision
    }

    /// Number of `GET /artifacts` list refreshes satisfied by HTTP 304 Not Modified.
    pub fn artifacts_not_modified_count(&self) -> u64 {
        self.updates.artifacts_not_modified
    }

    /// Requests and bytes read per Updates route (`clarp_net::TRAFFIC_ROUTES`)
    /// since the last call, for the minute's memory line.
    pub fn take_list_traffic(&self) -> std::collections::BTreeMap<&'static str, clarp_net::Traffic> {
        self.api.take_traffic()
    }

    // Peer items have a qualified session and an unqualified agent id.
    // Look up the owner on its own Host. Legacy items omit this field.
    fn matches_item_owner(&self, session: &str, item: &Value) -> bool {
        let Some(owner) = item.get("agent_id").filter(|id| !id.is_null()) else {
            return true;
        };
        let Some(owner) = owner.as_str() else {
            return false;
        };
        if owner.is_empty() {
            return true;
        }
        on_peer!(self.peer_ref(session), |engine, local| engine
            .matches_item_owner(local, item));
        self.roster
            .find(session)
            .or_else(|| self.verified_route(session))
            .or_else(|| self.archived.find(session))
            .is_some_and(|row| row.agent_id == owner)
    }

    /// The Updates list and roster refresh independently. A stale question
    /// cannot light up a replacement chat or direct Ctrl+J there.
    pub fn pending_attention_sessions(&self) -> impl Iterator<Item = &str> {
        let roster = self.roster();
        self.attention_items().iter().filter_map(move |item| {
            let session = item.get("session")?.as_str()?;
            roster.find(session)?;
            self.matches_item_owner(session, item).then_some(session)
        })
    }

    /// The next chat that wants the user after the selected one: unread,
    /// waiting, or holding a pending attention item. Empty when none.
    pub fn next_attention_session(&self) -> String {
        self.attention_queue()
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    /// The agents Ctrl+J will visit, in order (the explorer numbers them).
    pub fn attention_queue(&self) -> Vec<String> {
        let pending: Vec<String> = self
            .pending_attention_sessions()
            .map(str::to_owned)
            .collect();
        self.roster().attention_queue(&self.selected, &pending)
    }

    fn session_artifacts<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a Value> {
        let matches = self.chat_artifacts_match_log(session);
        self.update_artifacts().iter().filter(move |item| {
            matches
                && item.get("session").and_then(Value::as_str) == Some(session)
                && self.matches_item_owner(session, item)
        })
    }

    /// The artifacts one agent produced (profile panel).
    pub fn artifacts_for_session(&self, session: &str) -> Vec<Value> {
        self.session_artifacts(session).cloned().collect()
    }

    /// Count of artifacts with non-empty `artifact_id` belonging to `session`,
    /// without its Stories and without cloning `serde_json::Value` rows.
    pub fn artifact_count_for_session(&self, session: &str) -> usize {
        self.session_artifacts(session)
            .filter(|a| {
                let kind = a.get("type").and_then(Value::as_str).unwrap_or_default();
                !clarp_core::artifact_summary::is_story(kind)
                    && a.get("artifact_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
            })
            .count()
    }

    /// Visits every artifact belonging to `session` by reference without
    /// cloning `serde_json::Value` rows.
    pub fn for_each_session_artifact(&self, session: &str, mut visit: impl FnMut(&Value)) {
        // What an organization shares is its own chat.
        if let Some(row) = self.shared_row(session) {
            return visit(row);
        }
        for artifact in self.session_artifacts(session) {
            visit(artifact);
        }
    }

    pub fn artifact_is_viewable_report(&self, artifact: &Object) -> bool {
        clarp_core::text::artifact_is_viewable_report(artifact)
    }

    /// The report view's model for an artifact; None when it has none.
    pub fn report_for_artifact(&self, artifact_id: &str) -> Option<Object> {
        let (row, owner) = self.artifact_with_owner(artifact_id)?;
        clarp_core::text::report_for_artifact(std::slice::from_ref(row.as_ref()), artifact_id, &owner.base_url)
    }

    /// A library row carries its qualified session. Two Hosts may issue the
    /// same artifact ID, so never fall back to another Host after selection.
    pub fn library_artifact(&self, id: &str, session: &str) -> Option<&Value> {
        let owner = self.artifact_host(session)?;
        // A peer without a chat has no qualified session. An empty session
        // must never turn that peer's row into a primary confirmation.
        if session.is_empty() && !self.peers.list.is_empty()
            && !self.form_owner(id).is_some_and(|owner| std::ptr::eq(owner, self))
        {
            return None;
        }
        self.update_artifacts()
            .iter()
            .find(|row| row["artifact_id"] == id && row["session"].as_str().unwrap_or_default() == session)
            .or_else(|| owner.updates.libraries.filtered_rows()?.iter().find(|row| {
                row["artifact_id"] == id && row["session"].as_str().unwrap_or_default() == session
            }))
    }

    pub(crate) fn artifact_host(&self, session: &str) -> Option<&Engine> {
        let owner = match self.peer_ref(session) {
            None => self,
            Some(peer) => {
                let (owner, _) = peer?;
                if clarp_core::all_hosts::split(session)?.0 != owner.server_id() {
                    return None;
                }
                owner
            }
        };
        (owner.artifact_identity_ready() && !owner.updates.identifying).then_some(owner)
    }

    pub fn artifact_host_scope(&self, session: &str) -> Option<String> {
        if only_here(session) {
            return self.shared_scope(session).map(str::to_owned);
        }
        self.artifact_host(session).map(Engine::native_scope)
    }

    /// Use the issuing engine's current row even between merged-list rebuilds.
    /// Never let an older book authorize an ID now assigned to another chat.
    pub(crate) fn selected_artifact(&self, session: &str, id: &str) -> Option<(&Engine, &Value)> {
        let owner = self.artifact_host(session)?;
        let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
        let row = match owner.updates.artifacts().iter().find(|a| a["artifact_id"] == id) {
            Some(row) if row["session"].as_str().unwrap_or_default() == local => row,
            Some(_) => return None,
            None => match owner.updates.libraries.filtered_rows().and_then(|rows| rows.iter().find(|row| {
                row["artifact_id"] == id && row["session"].as_str().unwrap_or_default() == session
            })) {
                Some(row) => row,
                None => owner.publication_row(local, id)?,
            },
        };
        Some((owner, row))
    }

    /// A report can share its ID with a native artifact or another report
    /// on a paired Host. Resolve all three inputs on the selected Host.
    pub fn selected_report_row(&self, session: &str, id: &str) -> Option<(&Value, crate::Hydration, &str)> {
        if let Some(row) = self.shared_row(id) {
            return (row["session"] == session).then(|| (row, self.shared_hydration(id), ""));
        }
        let (owner, row) = self.selected_artifact(session, id)?;
        Some((row, owner.local_hydration(id), &owner.base_url))
    }

    pub fn library_artifact_status(&self, session: &str, id: &str) -> &str {
        if only_here(id) {
            return self.shared_status(id).0;
        }
        self.artifact_host(session)
            .and_then(|owner| owner.updates.artifact_status.get(id))
            .map_or("", |status| status.text.as_str())
    }

    /// An artifact by its id: one of the Updates (every listed Host's),
    /// else one an agent's publications listed.
    pub fn artifact_by_id(&self, artifact_id: &str) -> Option<Value> {
        self.artifact_row(artifact_id).map(std::borrow::Cow::into_owned)
    }

    /// 0..1, or negative when the job reports no progress.
    pub fn background_job_progress(&self, job: &Object) -> f64 {
        clarp_core::jobs::job_progress(job)
    }

    /// A resolve, cancel or discard is in flight. Lists that know the
    /// publishing session use `library_discard_pending` for discards.
    pub fn update_action_pending(&self, kind: &str, id: &str) -> bool {
        if kind == "artifact-discard" {
            on_peer!(self.artifact_peer_ref(id), |engine, _local| engine.update_action_pending(kind, id));
            return self.updates.discard_pending(id);
        }
        on_peer!(self.owner_ref(id), |engine, _local| engine.update_action_pending(kind, id));
        self.updates.pending_actions.contains_key(&format!("{kind}:{id}"))
    }

    /// One job's detail (`job`, `timeline`, `progress`, `log`) once read,
    /// or why it could not be.
    pub fn job_detail(&self, job_id: &str) -> Option<&Result<Object, String>> {
        self.updates.job_details.get(job_id)
    }

    /// How the job's latest stop went ("" before any).
    pub fn job_outcome(&self, job_id: &str) -> &str {
        self.updates.job_outcomes.get(job_id).map_or("", String::as_str)
    }

    /// An agent's processes (jobs, sub-agents, helpers) for its popover.
    pub fn agent_processes(&self, session: &str) -> Option<Object> {
        on_peer!(self.peer_ref(session), |engine, local| engine.agent_processes(local));
        clarp_core::roster::describe_agent_processes(&self.roster, &self.updates.jobs, session)
    }

    /// Capture manual library demand before the feature registry is reset.
    /// reset_artifact_summary retires requests and remembers individual reads.
    pub(crate) fn suspend_updates(&mut self) {
        let automatic = self.needs_artifacts_and_attention_feed();
        let updates = &mut self.updates;
        let artifacts = &updates.feeds[Feed::Artifacts as usize];
        updates.identifying |= self.server_info_loaded;
        updates.reload_library |= artifacts.pending
            || (!automatic && artifacts.generation > 0)
            || !updates.items_pending.is_empty()
            || !updates.discards.is_empty();
        if updates.feeds.iter().any(|state| state.pending) || updates.reload_library || !updates.artifacts.is_empty() {
            self.changes.push(Change::Updates);
        }
    }

    /// Called after server-info has established the Host and credential.
    /// An older publication can be outside the entire recent-artifacts list.
    pub(crate) fn resume_updates(&mut self) {
        if self.updates.discards.is_empty() {
            return;
        }
        let scope = self.native_scope();
        self.updates.discards.retain(|_, discard| discard.scope == scope);
        let ids: Vec<_> = self.updates.discards.iter()
            .filter(|(_, d)| d.tag.is_none()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            if !self.updates.artifact_status.contains_key(&id) {
                self.updates.put_artifact_status(id.clone(), (
                    // i18n: Native artifact view. Update warning when a connection drops before the action is confirmed.
                    tr!("Connection interrupted. Check the result before retrying."), StatusTone::Danger,
                ));
            }
            self.check_interrupted_discard(&id);
        }
    }

    /// An open canvas does its own read. If it closes before the answer,
    /// finish the check on the same Host through the ordinary item reader.
    pub(crate) fn check_interrupted_discard(&mut self, id: &str) {
        if !self.updates.identifying
            && self.updates.discards.get(id).is_some_and(|d| d.tag.is_none() && d.scope == self.native_scope())
            && !self.updates.items_pending.contains_key(id)
            && !self.native_canvas.as_ref().is_some_and(|c| c.id == id && c.loading())
        {
            self.fetch_local_artifact(id);
        }
    }
}

mod commands;
mod decision_links;
#[cfg(test)]
use decision_links::decision_target;
mod snooze;

impl Engine {
    pub(crate) fn resume_update_reads(&mut self) {
        self.updates.identifying = false;
        if std::mem::take(&mut self.updates.reload_library) {
            self.updates.feed(Feed::Artifacts).owed = Owed::User;
        }
        for feed in Feed::ALL {
            let state = self.updates.feed(feed);
            if !state.pending && state.owed != Owed::Nothing {
                self.start_list(feed, Instant::now());
            }
        }
        for id in std::mem::take(&mut self.updates.items_owed) {
            // A suspended canvas will read its own detail after verification.
            if !self.native_canvas.as_ref().is_some_and(|c| c.id == id && c.loading()) {
                self.fetch_local_artifact(&id);
            }
        }
    }
}

/// An answer that a Host has saved as an artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAnswer {
    /// What `save_answer_as_artifact` gave for it.
    pub ticket: String,
    pub message_id: String,
}

mod handlers;
pub(crate) use handlers::image_change;
mod media;
pub use media::MediaCard;
#[cfg(test)]
mod native_ui_tests;
#[cfg(test)]
mod tests;
