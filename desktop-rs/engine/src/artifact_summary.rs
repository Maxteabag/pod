//! Summary artifact lists (`representation=summary-v1`, Host feature
//! `artifact_summary_v1`) and the bodies they leave out, read back one
//! artifact at a time when something needs them.
//!
//! The list asks for summary rows only when `/server-info` advertises the
//! feature, and falls back only on the old Host's exact 400. An html_form's
//! content and a plan's goal history are read with `GET /artifacts/<id>`
//! when a view needs them (opening a form or report, the report viewer, a
//! plan's history), once per exact key however often they are asked for,
//! into a capped cache. A hydrated body goes back into its row only while
//! the row's marker still names it, so a decision or form never meets a
//! body of another revision; a reply for a row that has moved on since is
//! dropped. Another Host or credential empties the cache.
//!
//! A later version is read by its number: the Host says of a version whether
//! others in an organization had a part in it (`others`).

use std::collections::{HashMap, HashSet};

use clarp_core::artifact_summary::{self as summary, Check, Entry, HydrationCache};
use clarp_core::json::{self, Object};
use clarp_core::versions::{later_version, version_path};
use serde_json::Value;

use crate::shared_rows::only_here;
use crate::{Change, Engine};
use clarp_core::tr;

// i18n-screen: artifacts

pub(crate) mod others;

/// How many bodies the cache keeps, and their total size.
pub const CACHE_ENTRIES: usize = 24;
pub const CACHE_BYTES: usize = 32 << 20;

/// A summary row's form bigger than this (or of unknown size) is not read
/// whole when an event names it: the next summary list says what changed,
/// within the list's interval. Smaller ones are read at once, as before.
pub const EVENT_ITEM_BYTES: u64 = 256 << 10;

/// Where an artifact's omitted body stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hydration {
    /// The row holds everything (or never left anything out).
    Ready,
    /// Being read.
    Loading,
    /// Left out and not asked for (or not yet: the Host is still
    /// answering who it is).
    Omitted,
    /// The read failed; asking again retries.
    Failed(String),
    /// The Host has no such artifact any more (404).
    Gone,
    /// Not in the list.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Content,
    History,
    Plan,
    /// Who wrote what the row holds whole.
    Writer,
}

/// How a content is read, and with that what is known of who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// As its artifact is now: a first version.
    Now,
    /// As this version, of which the Host says whether others had a part in it.
    Version(u64),
    /// As its artifact is now, since the Host does not have that version.
    /// Nobody says who wrote it.
    Unsaid,
}

/// One `GET /artifacts/<id>` in flight, and the marker it was asked for.
struct Request {
    artifact_id: String,
    key: String,
    kind: Kind,
    way: Way,
    updated_at: i64,
    version: Value,
    sha256: Option<String>,
    digest: Option<String>,
}

pub(crate) struct ArtifactSummary {
    /// `/server-info` advertised the feature.
    advertised: bool,
    /// This Host refused summary-v1 (the exact 400): plain lists until the
    /// next connection.
    refused: bool,
    /// `server_id|credential` of the last `/server-info`.
    scope: String,
    /// `/server-info` answered since the last reconnect: reads may go out.
    ready: bool,
    cache: HydrationCache,
    next_request: u64,
    requests: HashMap<u64, Request>,
    /// Exact key -> the request reading it (one at a time).
    in_flight: HashMap<String, u64>,
    /// List request tags sent as summary-v1 -> the same list without it.
    list_tags: HashMap<String, String>,
    /// Artifact id -> the key whose read failed, and why.
    failed: HashMap<String, (String, String)>,
    gone: HashSet<String>,
    /// Ids a view asked for (opened, or about to open).
    wanted: HashSet<String>,
    /// The artifact the report viewer shows.
    in_view: Option<String>,
    /// Keys refetched once after a hash mismatch.
    refetched: HashSet<String>,
    /// History read while the Host's digest was pending: (count, last_at)
    /// it came with, kept for the view that asked until it closes or the
    /// marker moves.
    unpinned: HashMap<String, (u64, Option<i64>, Value)>,
    /// Hydration requests sent, per artifact (tests count them).
    sent: HashMap<String, u64>,
    /// Who wrote the pages that their rows hold whole.
    said: others::Said,
}

impl Default for ArtifactSummary {
    fn default() -> Self {
        ArtifactSummary {
            advertised: false,
            refused: false,
            scope: String::new(),
            ready: false,
            cache: HydrationCache::new(CACHE_ENTRIES, CACHE_BYTES),
            next_request: 0,
            requests: HashMap::new(),
            in_flight: HashMap::new(),
            list_tags: HashMap::new(),
            failed: HashMap::new(),
            gone: HashSet::new(),
            wanted: HashSet::new(),
            in_view: None,
            refetched: HashSet::new(),
            unpinned: HashMap::new(),
            sent: HashMap::new(),
            said: HashMap::new(),
        }
    }
}

fn id_of(row: &Value) -> &str {
    row.get("artifact_id").and_then(Value::as_str).unwrap_or_default()
}

impl Engine {
    // ---- queries ---------------------------------------------------------

    /// Opaque owner key for in-memory state. A reconnect suspends access
    /// until the same server, address and credential are verified again.
    pub fn verified_artifact_scope(&self) -> Option<&str> {
        let s = &self.artifact_summary;
        (s.ready && !s.scope.is_empty()).then_some(s.scope.as_str())
    }

    pub(crate) fn artifact_gone(&self, id: &str) -> bool {
        self.artifact_summary.gone.contains(id)
    }

    /// Lists ask for summary rows: advertised and not refused.
    pub fn artifact_summary_enabled(&self) -> bool {
        self.artifact_summary.advertised && !self.artifact_summary.refused
    }

    /// Where the artifact's omitted body stands.
    pub fn artifact_hydration(&self, artifact_id: &str) -> Hydration {
        if only_here(artifact_id) {
            return self.shared_hydration(artifact_id);
        }
        if let Some(peer) = self.artifact_peer_ref(artifact_id) {
            return peer.map_or(Hydration::Unknown, |(engine, _)| engine.artifact_hydration(artifact_id));
        }
        self.local_hydration(artifact_id)
    }

    pub(crate) fn local_hydration(&self, artifact_id: &str) -> Hydration {
        let s = &self.artifact_summary;
        if s.gone.contains(artifact_id) {
            return Hydration::Gone;
        }
        if s.requests.values().any(|r| r.kind == Kind::Writer && r.artifact_id == artifact_id) {
            return Hydration::Loading;
        }
        let Some(row) = self.updates.artifacts().iter().find(|a| id_of(a) == artifact_id) else {
            // The other lists request whole items. Summary hydration only
            // has a list marker to reconcile for an Updates row.
            return match self.local_row(artifact_id) {
                Some(row) if summary::complete(row) => Hydration::Ready,
                _ => Hydration::Unknown,
            };
        };
        if summary::complete(row) {
            return Hydration::Ready;
        }
        if s.requests.values().any(|r| r.artifact_id == artifact_id) {
            return Hydration::Loading;
        }
        match s.failed.get(artifact_id) {
            Some((_, why)) => Hydration::Failed(why.clone()),
            None => Hydration::Omitted,
        }
    }

    /// Hydrated bodies cached: (entries, bytes).
    pub fn artifact_cache_size(&self) -> (usize, usize) {
        (self.artifact_summary.cache.len(), self.artifact_summary.cache.bytes())
    }

    /// `GET /artifacts/<id>` hydrations sent for this artifact.
    pub fn artifact_hydrations_sent(&self, artifact_id: &str) -> u64 {
        on_peer!(self.artifact_peer_ref(artifact_id), |engine, _local| engine.artifact_hydrations_sent(artifact_id));
        self.artifact_summary.sent.get(artifact_id).copied().unwrap_or(0)
    }

    // ---- commands --------------------------------------------------------

    /// A view needs the artifact whole (opening a form or report, a plan's
    /// history): reads what its row left out unless it is already there or
    /// on its way. Asking again after a failure retries.
    pub fn need_artifact(&mut self, artifact_id: &str) -> Hydration {
        if only_here(artifact_id) {
            return self.shared_hydration(artifact_id);
        }
        if let Some(peer) = self.artifact_peer_mut(artifact_id) {
            return peer.map_or(Hydration::Unknown, |(engine, _)| engine.need_artifact(artifact_id));
        }
        self.need_local_artifact(artifact_id)
    }

    pub fn need_selected_artifact(&mut self, session: &str, id: &str) -> Hydration {
        if only_here(id) {
            return self.shared_hydration(id);
        }
        if self.selected_artifact(session, id).is_none() {
            return Hydration::Unknown;
        }
        match self.peer_mut(session) {
            Some(Some((peer, _))) => peer.need_local_artifact(id),
            Some(None) => Hydration::Unknown,
            None => self.need_local_artifact(id),
        }
    }

    /// Visible chat previews share the normal Host request and cache. A
    /// speculative read never pins the row, retries a failure or releases a
    /// concurrent viewer's interest. Large/unknown bodies wait for Open.
    pub fn preview_html_body(&mut self, session: &str, id: &str) {
        let Some((owner, row)) = self.selected_artifact(session, id) else { return };
        if row["type"] != "html_form" || owner.local_hydration(id) != Hydration::Omitted
            || owner.artifact_summary_defers(id) || !owner.artifact_summary.ready
        {
            return;
        }
        let owner = match self.peer_mut(session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return,
            None => self,
        };
        let already_wanted = !owner.artifact_summary.wanted.insert(id.to_owned());
        owner.reconcile_artifacts();
        if !already_wanted {
            owner.artifact_summary.wanted.remove(id);
        }
    }

    fn need_local_artifact(&mut self, artifact_id: &str) -> Hydration {
        if artifact_id.is_empty() || !self.artifact_identity_ready() {
            return Hydration::Unknown;
        }
        self.ask_again_for_writer(artifact_id);
        let state = self.local_hydration(artifact_id);
        if matches!(state, Hydration::Ready | Hydration::Gone | Hydration::Unknown) {
            return state;
        }
        self.artifact_summary.wanted.insert(artifact_id.to_owned());
        if self.artifact_summary.failed.remove(artifact_id).is_some() {
            self.changes.push(Change::Updates);
        }
        self.reconcile_artifacts();
        self.local_hydration(artifact_id)
    }

    /// The view that needed it is done with it.
    pub fn release_artifact(&mut self, artifact_id: &str) {
        on_peer!(self.artifact_peer_mut(artifact_id), |engine, _local| engine.release_local_artifact(artifact_id));
        self.release_local_artifact(artifact_id);
    }

    /// A delayed close must release the engine that started hydration,
    /// even if another Host now lists that id (or no Host does).
    pub fn release_artifact_for_owner(&mut self, id: &str, origin: &str, pairing: Option<&crate::MediaPairing>) {
        let matches = |engine: &Engine| {
            engine.form_event_origin() == origin && engine.media_pairing_for("").as_ref() == pairing
        };
        if matches(self) {
            self.release_local_artifact(id);
        } else if let Some(peer) = self.peers.list.iter_mut().find(|p| matches(&p.engine)) {
            peer.engine.release_local_artifact(id);
        }
    }

    fn release_local_artifact(&mut self, artifact_id: &str) {
        self.artifact_summary.wanted.remove(artifact_id);
        if self.artifact_summary.unpinned.remove(artifact_id).is_some() {
            self.reconcile_artifacts();
        }
    }

    /// Keep the report's id only on the engine displaying it. A peer
    /// report must never pin a future primary row with the same id.
    pub fn set_artifact_in_view(&mut self, artifact_id: Option<&str>) {
        self.set_report_in_view(artifact_id, None);
    }

    /// A merged list's selection is a qualified session plus an ID. Route
    /// the body request and its release on the same connection as the row.
    pub fn set_report_in_view(&mut self, id: Option<&str>, session: Option<&str>) {
        let id = id.filter(|id| !id.is_empty());
        let owner = id.and_then(|id| match session {
            Some(session) => self.selected_artifact(session, id).map(|(engine, _)| engine),
            None => self.form_owner(id),
        }).map(|engine| engine.api.media_owner());
        let update = |engine: &mut Engine| {
            let next = id.filter(|_| owner.as_ref().is_some_and(|o| o.ptr_eq(&engine.api.media_owner())));
            if engine.artifact_summary.in_view.as_deref() == next {
                return;
            }
            if let Some(previous) = engine.artifact_summary.in_view.take() {
                engine.release_local_artifact(&previous);
            }
            if let Some(id) = next {
                engine.artifact_summary.in_view = Some(id.to_owned());
                engine.need_local_artifact(id);
            }
        };
        update(self);
        for peer in &mut self.peers.list {
            update(&mut peer.engine);
        }
    }

    /// Smaller caps for tests.
    pub fn set_artifact_cache_limits(&mut self, entries: usize, bytes: usize) {
        self.artifact_summary.cache.set_limits(entries, bytes);
        self.reconcile_artifacts();
    }

    // ---- the list --------------------------------------------------------

    /// An event named this artifact: with summary lists, a big form no
    /// view needs waits for the next list instead of being read whole.
    pub(crate) fn artifact_summary_defers(&self, artifact_id: &str) -> bool {
        let s = &self.artifact_summary;
        if !self.artifact_summary_enabled() || s.wanted.contains(artifact_id) || s.in_view.as_deref() == Some(artifact_id) {
            return false;
        }
        let row = self.updates.artifacts().iter().find(|a| id_of(a) == artifact_id);
        row.and_then(summary::content_marker).is_some_and(|m| m.bytes.is_none_or(|bytes| bytes > EVENT_ITEM_BYTES))
    }

    /// The body of this whole item goes to the cache: its list is without.
    fn puts_aside(&self, item: &Value) -> bool {
        let s = &self.artifact_summary;
        s.advertised && !s.refused && s.ready && item["type"] == "html_form" && item["content"].is_string()
    }

    /// A whole item read for an event, as a summary list holds it: an
    /// html_form's body goes to the cache (its hash taken here) and the row
    /// gets a marker, so the list stays the same shape and size whichever
    /// way its rows came. `others`: whether they had a part in it, where
    /// that was said.
    pub(crate) fn summarize_item(&mut self, mut item: Value, others: Option<bool>) -> Value {
        if !self.puts_aside(&item) {
            return item;
        }
        let others = others.or(others::of_row(&item));
        let s = &mut self.artifact_summary;
        let Some(object) = item.as_object_mut() else { return item };
        let Some(Value::String(content)) = object.remove("content") else { return item };
        let id = object.get("artifact_id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let updated_at = object.get("updated_at").and_then(Value::as_i64).unwrap_or(0);
        let version = object.get("version").cloned().unwrap_or(Value::Null);
        let sha = summary::sha256_hex(&content);
        object.insert(
            "content_omitted".into(),
            serde_json::json!({"reason": "summary", "bytes": content.len(), "sha256": format!("{}{sha}", summary::CONTENT_HASH), "version": version, "updated_at": updated_at}),
        );
        let key = summary::content_key(&s.scope, &id, updated_at, &version);
        s.cache.insert(key, Entry::content(&id, &content, Some(sha)).by(others));
        item
    }

    /// The artifact list's path for this request: summary-v1 when the Host
    /// offers it (remembered by tag for the 400 fallback).
    pub(crate) fn artifact_list_path(&mut self, tag: &str, plain: &str) -> String {
        if !self.artifact_summary_enabled() {
            return plain.to_owned();
        }
        self.artifact_summary.list_tags.insert(tag.to_owned(), plain.to_owned());
        summary::with_representation(plain, summary::REPRESENTATION)
    }

    /// A list arrived: summary rows get the bodies cached for them, and
    /// views that need one have it read.
    pub(crate) fn artifact_list_applied(&mut self) {
        let listed: HashSet<String> = self.updates.artifacts().iter().map(|a| id_of(a).to_owned()).collect();
        self.artifact_summary.gone.retain(|id| !listed.contains(id));
        self.reconcile_artifacts();
    }

    /// Puts cached bodies into the rows whose markers name them, takes
    /// out those no longer cached, drops reads for rows that moved on, and
    /// reads what a view still needs.
    fn reconcile_artifacts(&mut self) {
        let (scope, ready) = (self.artifact_summary.scope.clone(), self.artifact_summary.ready);
        let mut needed: Vec<Request> = Vec::new();
        let mut current: HashMap<String, String> = HashMap::new();
        let mut changed = false;
        let mut rows = std::mem::take(self.updates.artifacts_mut());
        for row in rows.iter_mut() {
            let id = id_of(row).to_owned();
            let wanted = self.artifact_summary.wanted.contains(&id) || self.artifact_summary.in_view.as_deref() == Some(id.as_str());
            if let Some(marker) = summary::content_marker(row) {
                let key = summary::content_key(&scope, &id, marker.updated_at, &marker.version);
                current.insert(id.clone(), key.clone());
                let version = later_version(row);
                let valid = self.cached_valid(&key, marker.sha256.as_deref());
                let had = row.get("content").is_some();
                if valid && !had {
                    let content = self.artifact_summary.cache.peek(&key).and_then(|e| e.value.as_str()).map(str::to_owned);
                    summary::set_content(row, content);
                    changed = true;
                } else if !valid && had {
                    summary::set_content(row, None);
                    changed = true;
                }
                if !valid && wanted && ready {
                    let way = version.map_or(Way::Now, Way::Version);
                    needed.push(Request { artifact_id: id, key, kind: Kind::Content, way, updated_at: marker.updated_at, version: marker.version, sha256: marker.sha256, digest: None });
                }
            } else if let Some(marker) = summary::history_marker(row) {
                let updated_at = row.get("updated_at").and_then(Value::as_i64).unwrap_or(0);
                let revision = summary::plan_revision(row);
                let key = summary::plan_history_key(&scope, &id, marker.digest.as_deref().unwrap_or("pending"), updated_at, revision);
                current.insert(id.clone(), key.clone());
                let cached = match &marker.digest {
                    Some(_) => self.artifact_summary.cache.peek(&key).map(|e| &e.value),
                    None => self
                        .artifact_summary
                        .unpinned
                        .get(&id)
                        .filter(|(count, last_at, _)| *count == marker.count && *last_at == marker.last_at)
                        .map(|(_, _, value)| value),
                };
                let (available, had) = (cached.is_some(), summary::goal_history(row).is_some());
                if available && !had {
                    if let Some(value) = cached {
                        if value.is_object() {
                            summary::apply_hydrated_plan(row, value);
                        } else {
                            summary::set_goal_history(row, Some(value.clone()));
                        }
                    }
                    changed = true;
                } else if !available && had {
                    summary::set_goal_history(row, None);
                    changed = true;
                }
                if !available && wanted && ready {
                    needed.push(Request { artifact_id: id, key, kind: Kind::History, way: Way::Now, updated_at, version: Value::Null, sha256: None, digest: marker.digest });
                }
            } else if let Some(marker) = summary::plan_marker(row) {
                // Stamp a summary `plan_omitted` marker when `has_plan: true`
                // arrived without an inline `plan` object, so cache eviction
                // and subsequent reconciliations still recognise it as slim.
                if row.get("plan_omitted").is_none()
                    && summary::plan_object(row).is_none()
                    && let Some(obj) = row.as_object_mut()
                {
                    let mut m = serde_json::Map::new();
                    m.insert("reason".into(), Value::String("summary".into()));
                    m.insert("updated_at".into(), Value::from(marker.updated_at));
                    if let Some(rev) = marker.revision {
                        m.insert("revision".into(), Value::from(rev));
                    }
                    obj.insert("plan_omitted".into(), Value::Object(m));
                }
                let key = summary::plan_key(&scope, &id, marker.updated_at, marker.revision);
                current.insert(id.clone(), key.clone());
                let cached = self.artifact_summary.cache.peek(&key).map(|e| &e.value).filter(|v| v.is_object());
                let (available, had) = (cached.is_some(), summary::plan_object(row).is_some());
                if available && !had {
                    summary::set_plan(row, cached.cloned());
                    changed = true;
                } else if !available && had {
                    summary::set_plan(row, None);
                    changed = true;
                }
                if !available && wanted && ready {
                    needed.push(Request { artifact_id: id, key, kind: Kind::Plan, way: Way::Now, updated_at: marker.updated_at, version: Value::Null, sha256: None, digest: None });
                }
            }
        }
        *self.updates.artifacts_mut() = rows;
        // Retire reads and failures when the marker changes or disappears.
        // A late hydration 404 must not delete a replacement native canvas.
        let s = &mut self.artifact_summary;
        let retired: Vec<String> = s
            .in_flight
            .iter()
            .filter(|(key, n)| s.requests.get(*n).is_none_or(|r| r.kind != Kind::Writer && current.get(&r.artifact_id) != Some(*key)))
            .map(|(key, _)| key.clone())
            .collect();
        for key in retired {
            if let Some(n) = s.in_flight.remove(&key) {
                s.requests.remove(&n);
            }
        }
        s.failed.retain(|id, failed| current.get(id).is_some_and(|now| *now == failed.0));
        for request in needed {
            let s = &self.artifact_summary;
            if s.in_flight.contains_key(&request.key) || s.failed.contains_key(&request.artifact_id) {
                continue;
            }
            self.send_hydration(request);
            changed = true;
        }
        self.ask_for_writers();
        if changed {
            self.changes.push(Change::Updates);
        }
    }

    /// The key is cached with who had a part in it, and its content has the
    /// marker's hash once one is known (otherwise it is dropped, to be read
    /// again).
    fn cached_valid(&mut self, key: &str, sha256: Option<&str>) -> bool {
        let cache = &mut self.artifact_summary.cache;
        let Some(entry) = cache.peek_mut(key).filter(|entry| entry.others.is_some()) else { return false };
        let Some(expected) = sha256 else { return true };
        if entry.has_sha256(expected) {
            return true;
        }
        eprintln!("Artifacts: the cached content of {} does not match the Host's hash; reading it again", entry.artifact_id);
        cache.remove(key);
        false
    }

    fn send_hydration(&mut self, request: Request) {
        let s = &mut self.artifact_summary;
        s.next_request += 1;
        let n = s.next_request;
        *s.sent.entry(request.artifact_id.clone()).or_default() += 1;
        // flat-v1: a summary-capable Host leaves out only the duplicate
        // `payload`; an older one ignores it and answers in full. Either
        // way the top-level fields are read.
        let path = match request.way {
            Way::Version(number) => version_path(&request.artifact_id, number),
            Way::Now | Way::Unsaid => summary::with_representation(
                &format!("/artifacts/{}", clarp_core::endpoint::percent_encode_segment(&request.artifact_id)),
                clarp_core::update_feeds::FLAT_REPRESENTATION,
            ),
        };
        s.in_flight.insert(request.key.clone(), n);
        s.requests.insert(n, request);
        self.api.get_with_timeout(&format!("artifact-hydrate:{n}"), &path, crate::updates::UPDATES_TIMEOUT);
    }

    /// The request a reply answers, unless it was retired or superseded.
    fn take_hydration(&mut self, tag: &str) -> Option<Option<Request>> {
        let n = tag.strip_prefix("artifact-hydrate:")?.parse::<u64>().ok();
        let s = &mut self.artifact_summary;
        let Some(request) = n.and_then(|n| s.requests.remove(&n)) else { return Some(None) };
        if s.in_flight.get(&request.key) == n.as_ref() {
            s.in_flight.remove(&request.key);
        }
        Some(Some(request))
    }

    // ---- replies -----------------------------------------------------------

    /// Clears tracking for a conditional summary-v1 list request that returned 304.
    pub(crate) fn artifact_summary_not_modified(&mut self, tag: &str) {
        self.artifact_summary.list_tags.remove(tag);
    }

    /// True when the reply was a hydration's (a list's goes on to Updates).
    pub(crate) fn artifact_summary_json(&mut self, tag: &str, object: &Object) -> bool {
        self.artifact_summary.list_tags.remove(tag);
        let Some(request) = self.take_hydration(tag) else { return false };
        let Some(request) = request else { return true };
        if request.kind == Kind::Writer {
            return self.heard_of_writer(&request, Some(others::of_version(object)));
        }
        let (read, holds) = match request.way {
            Way::Version(_) => ("revision", "/payload/content"),
            Way::Now | Way::Unsaid => ("artifact", "/content"),
        };
        let item = object.get(read).filter(|a| a.is_object()).cloned().unwrap_or(Value::Null);
        let id = request.artifact_id.clone();
        match request.kind {
            Kind::Content => {
                let Some(content) = item.pointer(holds).and_then(Value::as_str) else {
                    // i18n: artifact card, why it did not load, after "Not loaded:" (lowercase)
                    return self.hydration_failed(
                        &id,
                        &request.key,
                        &tr!("the computer sent the artifact without its content"),
                    );
                };
                let others = match request.way {
                    Way::Version(_) => others::of_version(object),
                    Way::Now | Way::Unsaid => later_version(&item).is_some(),
                };
                let updated_at = item.get("updated_at").and_then(Value::as_i64).unwrap_or(0);
                let version = item.get("version").cloned().unwrap_or(Value::Null);
                // A version by its number never changes.
                if !matches!(request.way, Way::Version(_)) && (updated_at, &version) != (request.updated_at, &request.version) {
                    // It changed since the list: kept under its own key; the
                    // list catches up and its new marker finds it.
                    eprintln!("Artifacts: {id} changed since the list was read; reloading the list");
                    let key = summary::content_key(&self.artifact_summary.scope, &id, updated_at, &version);
                    self.artifact_summary.cache.insert(key, Entry::content(&id, content, None).by(others::of_row(&item)));
                    self.load_updates();
                    self.reconcile_artifacts();
                    return true;
                }
                match summary::check_content(request.sha256.as_deref(), content) {
                    Check::Mismatch => {
                        if self.artifact_summary.refetched.insert(request.key.clone()) {
                            eprintln!("Artifacts: {id}'s content does not match the Host's hash; reading it again");
                            self.send_hydration(request);
                        } else {
                            // i18n: artifact card, why it did not load, after "Not loaded:" (lowercase): the content arrived damaged
                            self.hydration_failed(
                                &id,
                                &request.key,
                                &tr!(
                                    "its content does not match what the computer said it would be"
                                ),
                            );
                        }
                        return true;
                    }
                    check => {
                        let known = if check == Check::Match { request.sha256.clone() } else { None };
                        let entry = Entry::content(&id, content, known).by(Some(others));
                        self.artifact_summary.cache.insert(request.key.clone(), entry);
                    }
                }
            }
            Kind::History => {
                let Some(plan) = summary::extract_hydrated_plan(&item).filter(|p| {
                    p.get("goal")
                        .and_then(|g| g.get("history"))
                        .is_some_and(Value::is_array)
                }) else {
                    // i18n: artifact card, why a plan did not load, after "Not loaded:" (lowercase)
                    return self.hydration_failed(
                        &id,
                        &request.key,
                        &tr!("the computer sent the plan without its history"),
                    );
                };
                match &request.digest {
                    Some(_) => {
                        self.artifact_summary.cache.insert(request.key.clone(), Entry::plan(&id, plan));
                    }
                    None => {
                        let marker = self.updates.artifacts().iter().find(|a| id_of(a) == id).and_then(summary::history_marker);
                        if let Some(marker) = marker {
                            self.artifact_summary.unpinned.insert(id.clone(), (marker.count, marker.last_at, plan));
                        }
                    }
                }
            }
            Kind::Plan => {
                let Some(plan) = summary::extract_hydrated_plan(&item) else {
                    // i18n: artifact card, why a plan did not load, after "Not loaded:" (lowercase)
                    return self.hydration_failed(
                        &id,
                        &request.key,
                        &tr!("the computer sent the plan without its details"),
                    );
                };
                self.artifact_summary
                    .cache
                    .insert(request.key.clone(), Entry::plan(&id, plan));
            }
            Kind::Writer => {}
        }
        self.artifact_summary.failed.remove(&id);
        self.reconcile_artifacts();
        self.changes.push(Change::Updates);
        true
    }

    /// True when the failure was a hydration's, or a summary list's that
    /// falls back (the old Host's exact 400: the same list, plain).
    pub(crate) fn artifact_summary_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        if let Some(plain) = self.artifact_summary.list_tags.remove(tag) {
            if !summary::is_unsupported_representation(status, message) {
                return false;
            }
            eprintln!("Artifacts: the Host refused representation={}; asking without it", summary::REPRESENTATION);
            self.artifact_summary.refused = true;
            self.api.get_with_timeout(tag, &plain, crate::updates::UPDATES_TIMEOUT);
            return true;
        }
        let Some(request) = self.take_hydration(tag) else { return false };
        let Some(request) = request else { return true };
        let lost = matches!(status, 400 | 404 | 409 | 410);
        if request.kind == Kind::Writer {
            return self.heard_of_writer(&request, lost.then_some(true));
        }
        if matches!(request.way, Way::Version(_)) && lost {
            eprintln!("Artifacts: the Host does not have this version of {} any more; reading it as it is", request.artifact_id);
            self.send_hydration(Request { way: Way::Unsaid, ..request });
            return true;
        }
        let (id, key) = (request.artifact_id, request.key);
        if status == 404 {
            eprintln!("Artifacts: {id} was deleted on the Host");
            let shown = self.artifact_summary.wanted.contains(&id) || self.artifact_summary.in_view.as_deref() == Some(id.as_str());
            if shown {
                let title = self.updates.artifacts().iter().find(|a| id_of(a) == id).map(|a| json::js_string(a.get("title"))).unwrap_or_default();
                // i18n: error banner, the artifact meant when it has no title; or its title in quotation marks (use the language's own quotation marks)
                let named = if title.is_empty() { tr!("This artifact") } else { tr!("“{}”", title) };
                // i18n: error banner: an artifact the user had open is gone; {} is "This artifact" or its quoted title
                self.set_error(&tr!("{} was deleted on the computer", named));
            }
            self.remove_deleted_artifact(&id);
            return true;
        }
        let detail = clarp_core::failure_text::plain(message, status);
        self.hydration_failed(&id, &key, &detail)
    }

    pub(crate) fn retire_deleted_body(&mut self, id: &str) {
        let s = &mut self.artifact_summary;
        s.cache.remove_artifact(id);
        s.said.remove(id);
        s.gone.insert(id.to_owned());
        s.wanted.remove(id);
        s.unpinned.remove(id);
        s.failed.remove(id);
        s.requests.retain(|_, request| request.artifact_id != id);
        s.in_flight.retain(|_, n| s.requests.contains_key(n));
    }

    fn hydration_failed(&mut self, artifact_id: &str, key: &str, why: &str) -> bool {
        eprintln!("Artifacts: {artifact_id} could not be read whole: {why}");
        self.artifact_summary.failed.insert(artifact_id.to_owned(), (key.to_owned(), why.to_owned()));
        self.changes.push(Change::Updates);
        true
    }

    // ---- the connection ----------------------------------------------------

    /// During a reconnect, a retained row cannot be served until the
    /// endpoint has confirmed the same identity again.
    pub(crate) fn artifact_identity_ready(&self) -> bool {
        self.artifact_summary.ready || (self.artifact_summary.scope.is_empty() && self.updates.initial_host())
    }

    pub(crate) fn clear_host_artifacts(&mut self) {
        self.reset_artifact_summary();
        let s = &mut self.artifact_summary;
        // Keep next_request monotonic: replies may already be queued.
        s.scope.clear();
        s.cache.clear();
        s.said.clear();
        s.unpinned.clear();
        s.refetched.clear();
        s.wanted.clear();
        s.gone.clear();
        s.sent.clear();
        s.in_view = None;
        self.reset_native_host();
        self.forget_playback_places();
        self.changes.push(Change::Processes);
    }

    /// `/server-info` answered: whether this Host offers summary rows, and
    /// whose cache this is (another Host or credential empties it).
    pub(crate) fn artifact_summary_server_info(&mut self, info: &Object) {
        let server = json::string(info, "server_id");
        let scope = summary::scope(&server, &self.base_url, &self.token);
        if !self.artifact_summary.scope.is_empty() && self.artifact_summary.scope != scope {
            // A credential change already retired the old connection. Only
            // different server IDs invalidate reads on the new connection.
            if self.artifact_summary.scope.rsplit_once('|').is_some_and(|(id, _)| id != server) {
                self.reset_transcript_images();
                self.media_identity = self.media_identity.wrapping_add(1);
                self.api.discard_host_bytes();
            }
            // A new Host can answer at the same address. Full rows and
            // publication books have no omission marker to invalidate.
            self.clear_host_artifacts();
        }
        self.set_avatar_scope((!server.trim().is_empty()).then(|| scope.clone()), true);
        let s = &mut self.artifact_summary;
        s.advertised = summary::advertised(info);
        s.refused = false;
        s.ready = true;
        s.said.retain(|_, (_, others)| others.is_some());
        if s.scope != scope {
            s.scope = scope;
            self.api.clear_conditional_etags();
        }
        self.reconcile_artifacts();
        self.resume_update_reads();
        self.resume_publications();
    }

    /// Another Host or token: nothing in flight survives, and nothing is
    /// read until `/server-info` says whose cache it is.
    pub(crate) fn reset_artifact_summary(&mut self) {
        self.updates.identifying |= !self.artifact_summary.scope.is_empty();
        if !std::mem::take(&mut self.updates.saving_answers).is_empty() {
            // i18n: an action whose answer was lost with the connection
            self.outage.unanswered = clarp_core::tr!("Connection interrupted. Check the result before retrying.");
        }
        if self.updates.retire_reads() {
            self.changes.push(Change::Updates);
        }
        self.suspend_publications();
        let s = &mut self.artifact_summary;
        s.advertised = false;
        s.refused = false;
        s.ready = false;
        s.requests.clear();
        s.in_flight.clear();
        s.list_tags.clear();
        s.failed.clear();
    }
}
