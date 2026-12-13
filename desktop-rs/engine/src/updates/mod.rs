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

use crate::{Change, Engine, MediaPairing, Message};
use clarp_core::tr;

/// Memory bounds for transient Updates panel maps so long-running desktop
/// sessions never retain unbounded artifact payloads or job log tails.
const MAX_ARTIFACT_BYTES_ENTRIES: usize = 16;
const MAX_ARTIFACT_BYTES_TOTAL: usize = 16 << 20;
const MAX_JOB_DETAILS_ENTRIES: usize = 32;
const MAX_STATUS_ENTRIES: usize = 256;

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

struct ItemRead {
    tag: String,
    again: bool,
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
    background_jobs: Vec<Value>,
    artifacts: Vec<Value>,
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
    /// `decision:<id>` or `job:<id>` while in flight.
    pending_actions: HashSet<String>,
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

    fn take_item<'a>(&mut self, tag: &'a str) -> Option<(&'a str, bool)> {
        let (_, id) = tag.strip_prefix("artifact-item:")?.split_once(':')?;
        if self.items_pending.get(id)?.tag != tag {
            return None;
        }
        Some((id, self.items_pending.remove(id)?.again))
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
    /// The nav rail's Updates badge.
    pub fn attention_count(&self) -> usize {
        self.attention_items().len()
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
        &self.updates.error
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

    /// The next chat that wants the user after the selected one: unread,
    /// waiting, or holding a pending attention item. Empty when none.
    pub fn next_attention_session(&self) -> String {
        let pending: Vec<String> = self
            .attention_items()
            .iter()
            .filter_map(|item| item.get("session").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        self.roster().next_attention_session(&self.selected, &pending).unwrap_or_default()
    }

    /// The agents Ctrl+J will visit, in order (the explorer numbers them).
    pub fn attention_queue(&self) -> Vec<String> {
        let pending: Vec<String> = self
            .attention_items()
            .iter()
            .filter_map(|item| item.get("session").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        self.roster().attention_queue(&self.selected, &pending)
    }

    /// The artifacts one agent produced (profile panel).
    pub fn artifacts_for_session(&self, session: &str) -> Vec<Value> {
        self.update_artifacts().iter().filter(|a| a.get("session").and_then(Value::as_str) == Some(session)).cloned().collect()
    }

    /// Count of artifacts with non-empty `artifact_id` belonging to `session`,
    /// without cloning `serde_json::Value` rows.
    pub fn artifact_count_for_session(&self, session: &str) -> usize {
        self.update_artifacts()
            .iter()
            .filter(|a| {
                a.get("session").and_then(Value::as_str) == Some(session)
                    && a.get("artifact_id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
            })
            .count()
    }

    /// Visits every artifact belonging to `session` by reference without
    /// cloning `serde_json::Value` rows.
    pub fn for_each_session_artifact(&self, session: &str, mut visit: impl FnMut(&Value)) {
        for artifact in self.update_artifacts() {
            if artifact.get("session").and_then(Value::as_str) == Some(session) {
                visit(artifact);
            }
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
        self.artifact_host(session)?;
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
            None => owner.publication_row(local, id)?,
        };
        Some((owner, row))
    }

    /// A report can share its ID with a native artifact or another report
    /// on a paired Host. Resolve all three inputs on the selected Host.
    pub fn selected_report_row(&self, session: &str, id: &str) -> Option<(&Value, crate::Hydration, &str)> {
        let (owner, row) = self.selected_artifact(session, id)?;
        Some((row, owner.local_hydration(id), &owner.base_url))
    }

    pub fn library_artifact_status(&self, session: &str, id: &str) -> &str {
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
        self.updates.pending_actions.contains(&format!("{kind}:{id}"))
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
        let now = chrono::Utc::now().timestamp_millis();
        clarp_core::roster::describe_agent_processes(&self.roster, &self.updates.jobs, session, now)
    }

    /// How the card's latest answer went: "Sending…", "Answers accepted"
    /// or "Not sent: …" ("" before any, and once a decision's is in).
    pub fn artifact_status(&self, artifact_id: &str) -> &str {
        on_peer!(self.artifact_peer_ref(artifact_id), |engine, _local| engine.artifact_status(artifact_id));
        self.updates.artifact_status.get(artifact_id).map_or("", |status| status.text.as_str())
    }

    /// The tone the card draws its status in (the text is in the user's
    /// language, so the card never reads it for this).
    pub fn artifact_status_tone(&self, artifact_id: &str) -> StatusTone {
        on_peer!(self.artifact_peer_ref(artifact_id), |engine, _local| engine.artifact_status_tone(artifact_id));
        self.updates.artifact_status.get(artifact_id).map_or(StatusTone::Plain, |status| status.tone)
    }

    /// A card the window could not open or send says why.
    pub fn set_artifact_status(&mut self, artifact_id: &str, status: &str) {
        self.set_artifact_status_in(artifact_id, status, StatusTone::Plain);
    }

    /// A card's status that reports a failure (drawn as one).
    pub fn set_artifact_problem(&mut self, artifact_id: &str, status: &str) {
        self.set_artifact_status_in(artifact_id, status, StatusTone::Danger);
    }

    fn set_artifact_status_in(&mut self, artifact_id: &str, status: &str, tone: StatusTone) {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.set_artifact_status_in(artifact_id, status, tone));
        self.set_local_artifact_status(artifact_id, status, tone);
    }

    pub fn set_selected_artifact_status(&mut self, session: &str, id: &str, status: &str, failed: bool) {
        if self.artifact_host(session).is_none() {
            return;
        }
        let tone = if failed { StatusTone::Danger } else { StatusTone::Plain };
        match self.peer_mut(session) {
            Some(Some((peer, _))) => peer.set_local_artifact_status(id, status, tone),
            Some(None) => {},
            None => self.set_local_artifact_status(id, status, tone),
        }
    }

    fn set_local_artifact_status(&mut self, artifact_id: &str, status: &str, tone: StatusTone) {
        self.updates.put_artifact_status(artifact_id.to_owned(), (status.to_owned(), tone));
        self.changes.push(Change::Updates);
    }

    /// Fetches an artifact's bytes from the Host (a poster, a file to
    /// open); `take_artifact_bytes` hands them over once they arrive.
    pub fn fetch_artifact_bytes(&mut self, artifact_id: &str, purpose: &str, path: &str) {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.fetch_artifact_bytes(artifact_id, purpose, path));
        let tag = format!("artifact-bytes:{purpose}:{artifact_id}:{}", uuid::Uuid::new_v4().simple());
        self.api.get_bytes(&self.updates.artifact_tag(&tag), path);
    }

    pub fn take_artifact_bytes(&mut self, artifact_id: &str, purpose: &str) -> Option<Result<Vec<u8>, String>> {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.take_artifact_bytes(artifact_id, purpose));
        self.updates.take_artifact_bytes(&format!("{purpose}:{artifact_id}"))
    }

    /// A library file can have no chat. Its unambiguous artifact owner
    /// chooses the connection. A supplied chat must agree with that owner.
    pub fn artifact_preview_source(&self, id: &str) -> Option<(MediaPairing, Option<&str>)> {
        let (row, owner) = self.artifact_with_owner(id)?;
        let session = match &row["session"] {
            Value::Null => "",
            Value::String(s) => s.as_str(),
            _ => return None,
        };
        let pairing = owner.transcript_image_pairing("")?;
        if owner.artifact_gone(id) || !row["deleted_at"].is_null()
            || (!session.is_empty() && self.transcript_image_pairing(session)? != pairing)
        {
            return None;
        }
        Some((pairing, owner.verified_artifact_scope()))
    }

    /// Keep the consumable tag local to the issuing engine, even for a
    /// sessionless peer. Never retry a missing owner against the primary.
    pub fn fetch_artifact_preview(&mut self, id: &str, pairing: &MediaPairing, path: &str) -> Option<TranscriptImageRequest> {
        if &self.artifact_preview_source(id)?.0 != pairing {
            return None;
        }
        let owner = self.form_owner_mut(id)?;
        let host = owner.base_url().to_owned();
        owner.fetch_transcript_image("", &host, path)
    }

    pub fn take_artifact_preview(&mut self, id: &str, request: &TranscriptImageRequest) -> TranscriptImageReply {
        if self.artifact_preview_source(id).is_some_and(|(p, _)| p == request.pairing)
            && let Some(owner) = self.form_owner_mut(id)
        {
            return owner.take_transcript_image(request);
        }
        self.abandon_transcript_image(request);
        TranscriptImageReply::Abandoned
    }

    /// The displayed roster already qualifies peer sessions.
    pub fn transcript_image_agent(&self, session: &str) -> &str {
        self.roster().find(session).or_else(|| self.archived().find(session))
            .map_or("", |agent| agent.agent_id.as_str())
    }

    /// The endpoint that owns a displayed chat, including a peer's chat.
    pub fn transcript_image_host(&self, session: &str) -> Option<&str> {
        match self.peer_ref(session) {
            Some(peer) => peer.map(|(engine, _)| engine.base_url()),
            None => Some(self.base_url()),
        }
    }

    /// A reconnecting chat can still display its pictures. A missing peer,
    /// retired token or rejected sign-in cannot authorize a cache hit.
    pub fn transcript_image_pairing(&self, session: &str) -> Option<MediaPairing> {
        let owner = match self.peer_ref(session) {
            Some(peer) => peer?.0,
            None => self,
        };
        if owner.connection_state() == "unauthorized" {
            return None;
        }
        owner.media_pairing_for("")
    }

    pub fn transcript_image_epoch(&self, session: &str) -> Option<u64> {
        match self.peer_ref(session) {
            Some(peer) => Some(peer?.0.live_epoch),
            None => Some(self.live_epoch),
        }
    }

    /// A completed image can survive a chat switch while its original
    /// engine is still mounted. This does not authorize a display slot.
    pub fn has_transcript_image_pairing(&self, pairing: &MediaPairing) -> bool {
        std::iter::once(self)
            .chain(self.peers.list.iter().map(|peer| peer.engine.as_ref()))
            .any(|owner| owner.transcript_image_pairing("").as_ref() == Some(pairing))
    }

    /// Request bytes using the displayed chat's own connection and token.
    pub fn fetch_transcript_image(&mut self, session: &str, host: &str, path: &str) -> Option<TranscriptImageRequest> {
        self.request_image(session, host, path, false)
    }

    /// Only mounted transcript pictures can settle without rebuilding cards.
    pub fn fetch_inline_picture(&mut self, session: &str, host: &str, path: &str) -> Option<TranscriptImageRequest> {
        self.request_image(session, host, path, true)
    }

    fn request_image(&mut self, session: &str, host: &str, path: &str, inline: bool) -> Option<TranscriptImageRequest> {
        let pairing = self.transcript_image_pairing(session)?;
        let owner = match self.peer_mut(session) {
            Some(peer) => peer?.0,
            None => self,
        };
        if owner.base_url() != host {
            return None;
        }
        let kind = if inline { "inline:" } else { "" };
        let tag = format!("transcript-image:{kind}{}", uuid::Uuid::new_v4().simple());
        owner.transcript_images.insert(tag.clone(), None);
        owner.api.get_bytes(&tag, path);
        Some(TranscriptImageRequest { session: session.to_owned(), pairing, tag })
    }

    /// Drop the consumer even if the peer was renamed or replaced. A late
    /// reply for this unique tag will no longer accumulate in the engine.
    pub fn abandon_transcript_image(&mut self, request: &TranscriptImageRequest) {
        if self.transcript_images.remove(&request.tag).is_some() {
            self.api.abandon_bytes(&request.tag);
            return;
        }
        for peer in &mut self.peers.list {
            if peer.engine.transcript_images.remove(&request.tag).is_some() {
                peer.engine.api.abandon_bytes(&request.tag);
                return;
            }
        }
    }

    pub fn take_transcript_image(&mut self, request: &TranscriptImageRequest) -> TranscriptImageReply {
        self.take_transcript_image_status(request).0
    }

    /// A failed upgrade may keep its thumbnail on a transport failure, but
    /// a refusal or deletion must also take the old thumbnail away.
    pub fn take_transcript_image_status(&mut self, request: &TranscriptImageRequest) -> (TranscriptImageReply, Option<u16>) {
        let abandoned = (TranscriptImageReply::Abandoned, None);
        if self.transcript_image_pairing(&request.session).as_ref() != Some(&request.pairing) {
            self.abandon_transcript_image(request);
            return abandoned;
        }
        let owner = match self.peer_mut(&request.session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return abandoned,
            None => self,
        };
        let Some(slot) = owner.transcript_images.get_mut(&request.tag) else { return abandoned };
        let Some(result) = slot.take() else { return (TranscriptImageReply::Pending, None) };
        owner.transcript_images.remove(&request.tag);
        match result {
            Ok(bytes) => (TranscriptImageReply::Received(Ok(bytes)), None),
            Err((message, status)) => (TranscriptImageReply::Received(Err(message)), Some(status)),
        }
    }

    pub(crate) fn reset_transcript_images(&mut self) {
        if !self.transcript_images.is_empty() {
            for (tag, _) in self.transcript_images.drain() {
                self.api.abandon_bytes(&tag);
            }
            self.changes.push(Change::Updates);
        }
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

    // ---- commands --------------------------------------------------------

    /// Answers an artifact's decision (iOS `submitDecision`): `action` is
    /// `resolve` with `{"choice"}` or `{"answer"}`, or `dismiss`; always
    /// against the revision the user saw. The artifacts reload after.
    pub fn send_decision(&mut self, artifact_id: &str, decision_id: &str, action: &str, body: Value, revision: i64) {
        // Attention aliases have their own namespace. Route through the same
        // unambiguous row as the card, including a peer or a held publication.
        if let Some(owner) = self.form_owner_mut(artifact_id) {
            owner.send_local_decision(artifact_id, decision_id, action, body, revision);
        }
    }

    // Notifications already chose a Host by decision. Their artifact ID
    // only names a status line and may be absent or not yet listed.
    pub(crate) fn send_local_decision(&mut self, artifact_id: &str, decision_id: &str, action: &str, mut body: Value, revision: i64) {
        let key = format!("decision:{decision_id}");
        if decision_id.is_empty() || !matches!(action, "resolve" | "dismiss") || self.updates.pending_actions.contains(&key) {
            return;
        }
        if let Some(object) = body.as_object_mut() {
            object.insert("expected_revision".into(), json!(revision));
        }
        self.updates.pending_actions.insert(key);
        // i18n: card status while its answer goes to the Host
        self.updates.put_artifact_status(artifact_id.to_owned(), (tr!("Sending…"), StatusTone::Plain));
        self.changes.push(Change::Updates);
        let path = format!("/decisions/{}/{action}", clarp_core::endpoint::percent_encode_segment(decision_id));
        self.api.post_json(&format!("decision-answer:{artifact_id}|{decision_id}"), &path, body, None);
    }

    /// Removes a non-decision artifact from Clarp (`POST /artifacts/{id}/discard`).
    /// Source files on disk are kept; the Host returns 409 if the artifact changed.
    pub fn discard_artifact(&mut self, artifact_id: &str, expected_updated_at: i64) {
        if let Some(peer) = self.artifact_peer_mut(artifact_id) {
            if let Some((engine, _)) = peer {
                engine.discard_artifact(artifact_id, expected_updated_at);
            }
            return;
        }
        self.discard_local_artifact(artifact_id, expected_updated_at);
    }

    pub fn library_discard_pending(&self, session: &str, id: &str) -> bool {
        self.artifact_host(session)
            .is_some_and(|owner| owner.updates.discard_pending(id))
    }

    pub fn discard_library_artifact(&mut self, session: &str, id: &str, expected_updated_at: i64) {
        if self.selected_artifact(session, id).is_none() {
            return;
        }
        if let Some(peer) = self.peer_mut(session) {
            if let Some((engine, _)) = peer {
                engine.discard_local_artifact(id, expected_updated_at);
            }
            return;
        }
        self.discard_local_artifact(id, expected_updated_at);
    }

    fn discard_local_artifact(&mut self, artifact_id: &str, expected_updated_at: i64) {
        if artifact_id.is_empty() || !self.artifact_identity_ready() || self.updates.identifying || self.updates.discard_pending(artifact_id) {
            return;
        }
        let tag = self.updates.next_artifact_tag("artifact-discard", artifact_id);
        let discard = Discard { scope: self.native_scope(), tag: Some(tag.clone()) };
        self.updates.discards.insert(artifact_id.to_owned(), discard);
        // i18n: card status while its deletion goes to the Host
        self.updates.pending_artifact_status(artifact_id, tr!("Deleting…"));
        self.changes.push(Change::Updates);
        let path = format!("/artifacts/{}/discard", clarp_core::endpoint::percent_encode_segment(artifact_id));
        self.api.post_json(
            &tag,
            &path,
            json!({ "expected_updated_at": expected_updated_at }),
            None,
        );
    }

    /// Sends an HTML form's answers (iOS `HTMLFormView`): a fresh submission
    /// id with the form's version; the Host's receipt must echo both.
    pub fn submit_html_form(&mut self, artifact_id: &str, version: Value, answers: Value) {
        if artifact_id.is_empty() || !answers.is_object() {
            return;
        }
        if let Some(owner) = self.form_owner_mut(artifact_id) {
            owner.post_html_form(artifact_id, version, answers);
        } else if self.updates.initial_host() && self.can_submit_unlisted()
            && self.artifact_identity_ready() && !self.artifact_gone(artifact_id)
        {
            self.post_html_form(artifact_id, version, answers);
        }
    }

    fn post_html_form(&mut self, artifact_id: &str, version: Value, answers: Value) {
        let submission = uuid::Uuid::new_v4().to_string();
        // i18n: card status while its answer goes to the Host
        self.updates.pending_artifact_status(artifact_id, tr!("Sending…"));
        self.changes.push(Change::Updates);
        let path = format!("/artifacts/{}/submit", clarp_core::endpoint::percent_encode_segment(artifact_id));
        let mut body = json!({"submission_id": submission, "version": version.clone(), "answers": answers});
        self.ask_voice(&mut body);
        self.api.post_json(&self.updates.artifact_tag(&format!("form-submit:{artifact_id}|{submission}|{version}")), &path, body, None);
    }

    /// Saves an assistant answer as a persistent `research` artifact (`POST /artifacts`).
    /// Returns `true` when the request was dispatched.
    pub fn save_answer_as_artifact(&mut self, session: &str, message_id: &str, markdown: &str) -> bool {
        on_peer!(self.peer_mut(session), |engine, local| {
            return engine.save_answer_as_artifact(local, message_id, markdown);
        });
        if session.is_empty() || markdown.trim().is_empty() || !self.artifact_identity_ready() {
            return false;
        }
        // i18n: fallback title when saving an assistant message as an artifact
        let fallback = tr!("Saved answer");
        let body = clarp_core::text::save_answer_artifact_payload(session, markdown, &fallback);
        self.api.create_artifact(&self.updates.artifact_tag(&format!("save-artifact:{session}|{message_id}")), body);
        true
    }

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
        self.request_library();
    }

    fn request_library(&mut self) {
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

    fn has_native_row(&self, id: &str) -> bool {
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
        let tag = self.updates.next_artifact_tag("artifact-item", artifact_id);
        let path = update_feeds::artifact_item_path(artifact_id, !self.updates.plain_artifacts);
        self.api.get_with_timeout(&tag, &path, UPDATES_TIMEOUT);
        self.updates.items_pending.insert(artifact_id.to_owned(), ItemRead { tag, again: false });
    }

    /// `user`: now, past the interval; otherwise an event's, at most once
    /// per interval with one trailing reload.
    pub(super) fn request_list(&mut self, feed: Feed, user: bool) {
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

    pub(super) fn start_list(&mut self, feed: Feed, now: Instant) {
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
            Feed::Attention => "/attention".to_owned(),
            Feed::Jobs => "/background-jobs".to_owned(),
            Feed::Artifacts => {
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

mod handlers;
mod media;
pub use media::MediaCard;
#[cfg(test)]
mod native_ui_tests;
#[cfg(test)]
mod tests;
