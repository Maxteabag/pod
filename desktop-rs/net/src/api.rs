//! Port of the C++ client's `ApiClient`.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use clarp_core::endpoint::{error_message, normalize_base, redirect_is_no_less_safe, resolve, same_origin};
use clarp_core::json::Object;
use clarp_core::media::{MAX_INLINE_MEDIA_BYTES, MAX_PORTRAIT_BYTES};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH};
use reqwest::{Method, StatusCode, redirect};
use serde_json::Value;
use tokio::runtime::Handle;
use url::Url;

use crate::USER_AGENT;
use clarp_core::tr;

// i18n-screen: errors

pub mod connectors;
mod execute;
mod media_range;
mod portrait_pressure;
pub use media_range::{MediaRange, MediaReadError};
pub use portrait_pressure::descriptor_exhausted;

const JSON_ACCEPT: &str = "application/json";
const MEDIA_ACCEPT: &str = "image/png,image/jpeg,image/webp,image/gif,image/*";

const JSON_ETAG_MAX_ENTRIES: usize = 128;
const JSON_ETAG_MAX_BYTES: usize = 16 * 1024 * 1024;
const JSON_ETAG_MAX_ITEM_BYTES: usize = 4 * 1024 * 1024;

const MEDIA_ETAG_MAX_ENTRIES: usize = 128;
const MEDIA_ETAG_MAX_BYTES: usize = 32 * 1024 * 1024;
const MEDIA_ETAG_MAX_ITEM_BYTES: usize = 12 * 1024 * 1024;

const CONDITIONAL_ETAG_MAX_ENTRIES: usize = 128;
const CONDITIONAL_ETAG_MAX_BYTES: usize = 64 * 1024;
const CONDITIONAL_ETAG_MAX_ITEM_BYTES: usize = 1024;

/// How long a request waits for its Host to accept the connection. A Host
/// that is off, asleep or out of reach fails within this instead of the
/// operating system's two minutes, so its chats say so soon.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// How long a media download may go without receiving anything (images,
/// avatars). A large image keeps going while bytes arrive; a stalled one
/// fails instead of leaving its picture loading for good.
pub const MEDIA_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum ApiReply {
    /// Shared with the conditional cache and any other waiters for this GET.
    Json { tag: String, object: Arc<Object> },
    NotModified { tag: String },
    /// A portrait request could not allocate a local socket.
    PortraitSocketUnavailable { tag: String, message: String },
    Bytes { tag: String, bytes: Vec<u8>, content_type: String },
    Failed { tag: String, message: String, status: u16 },
}

/// The client and endpoint installation that issued a queued request.
/// Clones share an identity. Two independent clients can have the same
/// generation, even for different Hosts.
#[derive(Debug, Clone)]
pub struct ReplyScope {
    client: Weak<AtomicU64>,
    generation: u64,
}

impl PartialEq for ReplyScope {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation && self.client.ptr_eq(&other.client)
    }
}

impl Eq for ReplyScope {}

#[derive(Default)]
struct Endpoint {
    base: Option<Url>,
    auth_header: Option<HeaderValue>,
}

#[derive(Clone)]
struct CachedBytes {
    bytes: Vec<u8>,
    content_type: String,
}

#[derive(Clone)]
struct CachedJson<V> {
    issued: u64,
    body: V,
}

type JsonCache<V> = Arc<Mutex<EtagCache<CachedJson<V>>>>;

struct JsonRead {
    issued: u64,
    validator: Option<HeaderValue>,
}

struct CachedEntry<V> {
    etag: HeaderValue,
    value: V,
    size_bytes: usize,
    last_used: u64,
}

struct EtagCache<V> {
    entries: HashMap<String, CachedEntry<V>>,
    total_bytes: usize,
    clock: u64,
    max_entries: usize,
    max_bytes: usize,
    max_item_bytes: usize,
}

impl<V: Clone> EtagCache<V> {
    fn new(max_entries: usize, max_bytes: usize, max_item_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            clock: 0,
            max_entries,
            max_bytes,
            max_item_bytes,
        }
    }

    fn etag(&self, key: &str) -> Option<HeaderValue> {
        self.entries.get(key).map(|entry| entry.etag.clone())
    }

    fn hit(&mut self, key: &str, refreshed_etag: Option<HeaderValue>) -> Option<V> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = clock;
        if let Some(etag) = refreshed_etag {
            entry.etag = etag;
        }
        Some(entry.value.clone())
    }

    fn insert(&mut self, key: String, etag: HeaderValue, value: V, size_bytes: usize) {
        if let Some(previous) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.size_bytes);
        }
        if size_bytes > self.max_item_bytes || size_bytes > self.max_bytes {
            return;
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries || self.total_bytes + size_bytes > self.max_bytes)
        {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.size_bytes);
            }
        }
        self.clock += 1;
        self.total_bytes += size_bytes;
        self.entries.insert(key, CachedEntry { etag, value, size_bytes, last_used: self.clock });
    }

    fn remove(&mut self, key: &str) {
        if let Some(removed) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.size_bytes);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

type Sink = Arc<dyn Fn(ReplyScope, ApiReply) + Send + Sync>;
type JsonInFlightKey = (u64, String, Option<Duration>, bool);
type BytesInFlightKey = (u64, String);

fn picture_too_large(tag: &str, length: usize) -> bool {
    (length > MAX_INLINE_MEDIA_BYTES && tag.starts_with("transcript-image:inline:"))
        || (length > MAX_PORTRAIT_BYTES && tag.starts_with("avatar:"))
}

fn oversized_picture(tag: String) -> ApiReply {
    let message = if tag.starts_with("avatar:") {
        "Portrait exceeds the size limit"
    } else {
        "Inline picture exceeds the size limit"
    };
    ApiReply::Failed { tag, message: message.into(), status: 413 }
}

// Only take the waiter lock when a limit is crossed, even if a file
// consumer keeps a much larger body streaming.
fn next_picture_limit(length: usize) -> usize {
    [MAX_INLINE_MEDIA_BYTES, MAX_PORTRAIT_BYTES].into_iter().filter(|&limit| limit >= length).min().unwrap_or(usize::MAX)
}

struct ByteRead {
    waiters: Vec<String>,
    /// Length at the last limit crossing. Late joins must observe it even
    /// if the stream stalls or the last file waiter leaves immediately.
    checked_length: usize,
    abandoned: Arc<AtomicBool>,
    // Removing the last waiter drops the sender, interrupting even a
    // blocked connect or response body read.
    _cancel: tokio::sync::oneshot::Sender<()>,
}

/// Requests to one of the Updates lists and the bytes they read (after
/// gzip decoding), for the minute's memory line: the 2026-10-13 artifact
/// reloads were found from the Host's log, not the client's.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Traffic {
    pub requests: u64,
    pub bytes: u64,
}

/// The routes counted: `GET /artifacts`, `GET /artifacts/<id>`,
/// `/attention` and `/background-jobs`.
pub const TRAFFIC_ROUTES: [&str; 4] = ["artifacts", "artifact", "attention", "jobs"];

fn traffic_route(url: &Url) -> Option<&'static str> {
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    match (segments.next()?, segments.next(), segments.next()) {
        ("artifacts", None, None) => Some("artifacts"),
        ("artifacts", Some(_), None) => Some("artifact"),
        ("attention", None, None) => Some("attention"),
        ("background-jobs", None, None) => Some("jobs"),
        _ => None,
    }
}

/// Poll/read GET endpoints whose concurrent identical requests can share one
/// in-flight HTTP round trip. Boundary-fenced routes (`/live`, `/log`) and
/// versioned artifact hydrations (`/artifacts/<id>`, which may be retired and
/// re-fetched mid-flight when a row moves on) stay independent.
fn is_coalesceable_get(url: &Url) -> bool {
    let Some(mut segments) = url.path_segments().map(|s| s.filter(|seg| !seg.is_empty())) else {
        return false;
    };
    let Some(first) = segments.next() else { return false };
    let second = segments.next();
    let third = segments.next();
    matches!(
        (first, second, third),
        ("agents", Some(_), None)
            | ("artifacts", None, None)
            | ("attention", None, None)
            | ("attention", Some("inbox"), None)
            | ("background-jobs", None, None)
            | ("agent-model-options", None, None)
            | ("backend-usage", None, None)
            | ("agent-conversations", None, None)
            | ("server-info", None, None)
            | ("tool-explanations", Some("settings"), None)
            | ("notification-settings", None, None)
            | ("coordination-settings", None, None)
            | ("lane-settings", None, None)
            | ("send-settings", None, None)
            | ("orchestrator", Some("settings"), None)
            | ("voices", None, None)
            | ("teams", None, None)
            | ("intentions", None, None)
            | ("dashboards", None, None)
            | ("diagnostics", Some("health"), None)
            | ("transcription-capabilities", None, None)
            | ("tts", Some("providers"), None)
            | ("skills", Some("loaded"), None)
            | ("mcp", Some("loaded"), None)
    )
}

/// Every reply is tagged by the caller. Replies to requests issued before the
/// latest `set_endpoint` are dropped: a slow answer from the previous Host
/// must never land in the new Host's state.
#[derive(Clone)]
pub struct ApiClient {
    endpoint: Arc<RwLock<Endpoint>>,
    generation: Arc<AtomicU64>,
    api: reqwest::Client,
    media: reqwest::Client,
    runtime: Handle,
    sink: Sink,
    traffic: Arc<Mutex<BTreeMap<&'static str, Traffic>>>,
    json_etag: JsonCache<Arc<Object>>,
    conditional_etags: JsonCache<()>,
    bytes_etag: Arc<Mutex<EtagCache<CachedBytes>>>,
    in_flight_json: Arc<Mutex<HashMap<JsonInFlightKey, Vec<String>>>>,
    in_flight_bytes: Arc<Mutex<HashMap<BytesInFlightKey, ByteRead>>>,
}

enum Body {
    None,
    Json(Value),
    Bytes { body: Vec<u8>, content_type: String, headers: Vec<(String, String)> },
}

impl ApiClient {
    /// For immediate consumption. Queueing callers use [`Self::new_scoped`].
    pub fn new(runtime: Handle, sink: impl Fn(ApiReply) + Send + Sync + 'static) -> Self {
        Self::new_scoped(runtime, move |_, reply| sink(reply))
    }

    /// Queue the scope with each reply and compare it with [`Self::reply_scope`]
    /// when draining the queue, before applying any part of the reply.
    pub fn new_scoped(runtime: Handle, sink: impl Fn(ReplyScope, ApiReply) + Send + Sync + 'static) -> Self {
        let api = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            .tcp_keepalive(Some(Duration::from_secs(30)))
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .http2_keep_alive_interval(Some(Duration::from_secs(30)))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_keep_alive_while_idle(true)
            .http2_adaptive_window(true)
            .redirect(redirect::Policy::custom(|attempt| {
                let safe = attempt
                    .previous()
                    .last()
                    .is_none_or(|from| redirect_is_no_less_safe(from, attempt.url()));
                if !safe {
                    attempt.error("Refusing a redirect to a less secure URL")
                } else if attempt.previous().len() >= 10 {
                    attempt.error("Too many redirects")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .expect("HTTP client builds");
        // Media requests carry the credential into a renderer-owned path, so a
        // redirect may never leave the origin, even an "upgrade" to https.
        let media = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(MEDIA_READ_TIMEOUT)
            .tcp_nodelay(true)
            .tcp_keepalive(Some(Duration::from_secs(30)))
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .http2_keep_alive_interval(Some(Duration::from_secs(30)))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_keep_alive_while_idle(true)
            .http2_adaptive_window(true)
            .redirect(redirect::Policy::custom(|attempt| {
                let first = attempt.previous().first().cloned();
                match first {
                    Some(origin) if same_origin(attempt.url(), &origin) && attempt.previous().len() < 10 => {
                        attempt.follow()
                    }
                    _ => attempt.error("Refusing cross-origin authenticated media redirect"),
                }
            }))
            .build()
            .expect("HTTP client builds");
        Self {
            endpoint: Arc::default(),
            generation: Arc::default(),
            api,
            media,
            runtime,
            sink: Arc::new(sink),
            traffic: Arc::default(),
            json_etag: Arc::new(Mutex::new(EtagCache::new(
                JSON_ETAG_MAX_ENTRIES,
                JSON_ETAG_MAX_BYTES,
                JSON_ETAG_MAX_ITEM_BYTES,
            ))),
            conditional_etags: Arc::new(Mutex::new(EtagCache::new(
                CONDITIONAL_ETAG_MAX_ENTRIES,
                CONDITIONAL_ETAG_MAX_BYTES,
                CONDITIONAL_ETAG_MAX_ITEM_BYTES,
            ))),
            bytes_etag: Arc::new(Mutex::new(EtagCache::new(
                MEDIA_ETAG_MAX_ENTRIES,
                MEDIA_ETAG_MAX_BYTES,
                MEDIA_ETAG_MAX_ITEM_BYTES,
            ))),
            in_flight_json: Arc::default(),
            in_flight_bytes: Arc::default(),
        }
    }

    /// The currently installed endpoint, without retaining this client or its bearer.
    pub fn reply_scope(&self) -> ReplyScope {
        ReplyScope { client: Arc::downgrade(&self.generation), generation: self.media_generation() }
    }

    pub fn set_endpoint(&self, base: Url, token: &str) {
        let normalized = normalize_base(base);
        let auth_header = (!token.is_empty())
            .then(|| HeaderValue::from_str(&format!("Bearer {token}")).ok())
            .flatten();
        let mut endpoint = self.endpoint.write().expect("endpoint lock");
        let same = endpoint.base.as_ref() == Some(&normalized) && endpoint.auth_header == auth_header;
        endpoint.base = Some(normalized);
        endpoint.auth_header = auth_header;
        // A generation cannot become visible with the old credential.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cancel_byte_reads();
        if !same {
            self.bytes_etag.lock().expect("etag lock").clear();
        }
        self.reset_json(!same);
    }

    // Under the endpoint write lock, before a new request can read a
    // previous credential's validator or register its own waiters.
    fn reset_json(&self, changed: bool) {
        if changed {
            self.json_etag.lock().expect("etag lock").clear();
            self.conditional_etags.lock().expect("etag lock").clear();
        }
        self.in_flight_json.lock().expect("in-flight lock").clear();
    }

    /// The counted routes' requests and bytes since the last call.
    pub fn take_traffic(&self) -> BTreeMap<&'static str, Traffic> {
        std::mem::take(&mut *self.traffic.lock().expect("traffic lock"))
    }

    pub fn resolve(&self, path: &str) -> Option<Url> {
        let endpoint = self.endpoint.read().expect("endpoint lock");
        endpoint.base.as_ref().and_then(|base| resolve(base, path))
    }

    pub fn get(&self, tag: &str, path: &str, query: &[(&str, &str)]) {
        self.send_json(tag, Method::GET, path, query, Body::None, None, false);
    }

    /// A GET that fails with a timeout once `timeout` passes without the
    /// whole reply (body included).
    pub fn get_with_timeout(&self, tag: &str, path: &str, timeout: Duration) {
        self.send_json(tag, Method::GET, path, &[], Body::None, Some(timeout), false);
    }

    /// A conditional GET that stores only the response's `ETag` (never a
    /// duplicate parsed JSON DOM) and answers `ApiReply::NotModified` on HTTP
    /// 304 so callers that already hold the applied state skip JSON decoding
    /// and state diffing altogether.
    pub fn get_if_modified_with_timeout(&self, tag: &str, path: &str, timeout: Duration) {
        self.send_json(tag, Method::GET, path, &[], Body::None, Some(timeout), true);
    }

    /// Drops the stored conditional `ETag` for `path`, forcing the next
    /// conditional GET to fetch a full `200 OK` body.
    pub fn clear_conditional_etag(&self, path: &str) {
        let endpoint = self.endpoint.read().expect("endpoint lock");
        if let Some(url) = endpoint.base.as_ref().and_then(|base| resolve(base, path)) {
            self.conditional_etags.lock().expect("etag lock").remove(url.as_str());
        }
    }

    /// Drops all stored conditional `ETag`s for this client.
    pub fn clear_conditional_etags(&self) {
        self.conditional_etags.lock().expect("etag lock").clear();
    }

    pub fn post_json(&self, tag: &str, path: &str, body: Value, timeout: Option<Duration>) {
        self.send_json(tag, Method::POST, path, &[], Body::Json(body), timeout, false);
    }

    /// Creates a new artifact on the Host (`POST /artifacts`).
    pub fn create_artifact(&self, tag: &str, body: Value) {
        self.post_json(tag, "/artifacts", body, None);
    }

    /// Lists explicit Story artifacts on the Host (`GET /artifacts?type=story`).
    pub fn list_story_artifacts(&self, tag: &str, flat: bool, timeout: Duration) {
        let mut path = String::from("/artifacts?type=story&limit=50&order=updated");
        if flat {
            path.push_str("&representation=flat-v1");
        }
        self.get_if_modified_with_timeout(tag, &path, timeout);
    }

    // ---- intentions --------------------------------------------------------

    /// Lists tracked intentions, projected uncaptured activity, and summary (`GET /intentions`).
    pub fn list_intentions(&self, tag: &str) {
        self.get(tag, "/intentions", &[]);
    }

    /// Lists tracked intentions, optionally omitting projected `uncaptured_activity` rows.
    pub fn list_intentions_with_options(&self, tag: &str, include_uncaptured: bool) {
        if include_uncaptured {
            self.get(tag, "/intentions", &[]);
        } else {
            self.get(tag, "/intentions", &[("include_uncaptured", "false")]);
        }
    }

    /// Loads one intention by id (`GET /intentions/{id}`).
    pub fn get_intention(&self, tag: &str, id: &str) {
        let path = format!("/intentions/{}", clarp_core::endpoint::percent_encode_segment(id));
        self.get(tag, &path, &[]);
    }

    /// Creates or updates a tracked intention (`PUT /intentions/{id}`).
    pub fn upsert_intention(&self, tag: &str, id: &str, body: Value) {
        let path = format!("/intentions/{}", clarp_core::endpoint::percent_encode_segment(id));
        self.put_json(tag, &path, body);
    }

    /// Deletes a tracked intention (`DELETE /intentions/{id}`).
    pub fn delete_intention(&self, tag: &str, id: &str) {
        let path = format!("/intentions/{}", clarp_core::endpoint::percent_encode_segment(id));
        self.delete(tag, &path);
    }

    /// Merges a fragment intention into a target intention (`POST /intentions/merge`).
    pub fn merge_intentions(&self, tag: &str, body: Value) {
        self.post_json(tag, "/intentions/merge", body, None);
    }

    /// Promotes an uncaptured projected goal/plan into a tracked intention (`POST /intentions/promote`).
    pub fn promote_intention(&self, tag: &str, body: Value) {
        self.post_json(tag, "/intentions/promote", body, None);
    }

    // ---- dashboards --------------------------------------------------------

    /// Lists all custom dashboards served by this Host (`GET /dashboards`).
    pub fn list_dashboards(&self, tag: &str) {
        self.get(tag, "/dashboards", &[]);
    }

    /// Loads a custom dashboard's live payload (`GET /dashboards/{id}`).
    pub fn get_dashboard(&self, tag: &str, id: &str) {
        let path = format!("/dashboards/{}", clarp_core::endpoint::percent_encode_segment(id));
        self.get(tag, &path, &[]);
    }

    /// Runs a dashboard's `action_command` (`POST /dashboards/{id}/action`).
    pub fn run_dashboard_action(&self, tag: &str, id: &str, body: Value) {
        let path = format!("/dashboards/{}/action", clarp_core::endpoint::percent_encode_segment(id));
        self.post_json(tag, &path, body, None);
    }

    /// Deletes a custom dashboard (`DELETE /dashboards/{id}`).
    pub fn delete_dashboard(&self, tag: &str, id: &str) {
        let path = format!("/dashboards/{}", clarp_core::endpoint::percent_encode_segment(id));
        self.delete(tag, &path);
    }

    pub fn put_json(&self, tag: &str, path: &str, body: Value) {
        self.send_json(tag, Method::PUT, path, &[], Body::Json(body), None, false);
    }

    pub fn delete(&self, tag: &str, path: &str) {
        self.send_json(tag, Method::DELETE, path, &[], Body::None, None, false);
    }

    /// A DELETE that says which run it means (a background job's
    /// `expected_generation`).
    pub fn delete_json(&self, tag: &str, path: &str, body: Value) {
        self.send_json(tag, Method::DELETE, path, &[], Body::Json(body), None, false);
    }

    pub fn post_bytes(&self, tag: &str, path: &str, body: Vec<u8>, content_type: &str, headers: &[(&str, &str)]) {
        let headers = headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let body = Body::Bytes { body, content_type: content_type.to_owned(), headers };
        self.send_json(tag, Method::POST, path, &[], body, None, false);
    }

    fn cancel_byte_reads(&self) {
        for (_, read) in self.in_flight_bytes.lock().expect("in-flight lock").drain() {
            read.abandoned.store(true, Ordering::Relaxed);
        }
    }

    /// The address has answered with a different server identity. Retire
    /// provisional bytes without disturbing unrelated JSON requests.
    pub fn discard_host_bytes(&self) {
        let _endpoint = self.endpoint.write().expect("endpoint lock");
        self.cancel_byte_reads();
        self.bytes_etag.lock().expect("etag lock").clear();
    }

    /// Fetch authenticated media (avatars, attachments). Only the Host's own
    /// origin may receive the bearer token.
    pub fn get_bytes(&self, tag: &str, path: &str) {
        let tag = tag.to_owned();
        // Capture the credential, origin and generation together. Otherwise
        // a concurrent re-pair can stamp an old bearer with a new generation.
        let endpoint = self.endpoint.read().expect("endpoint lock");
        let (url, auth, generation, cached_etag) = {
            let url = endpoint.base.as_ref().and_then(|base| {
                resolve(base, path).filter(|url| same_origin(url, base))
            });
            let cached_etag = url.as_ref().and_then(|url| self.bytes_etag.lock().expect("etag lock").etag(url.as_str()));
            (url, endpoint.auth_header.clone(), self.media_generation(), cached_etag)
        };
        let Some(url) = url else {
            drop(endpoint);
            self.deliver(generation, ApiReply::Failed { tag, message: "Refusing cross-origin authenticated media".into(), status: 0 });
            return;
        };
        let cache_key = url.as_str().to_owned();
        let coalescing_key: BytesInFlightKey = (generation, cache_key.clone());
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let abandoned = {
            let mut in_flight = self.in_flight_bytes.lock().expect("in-flight lock");
            if let Some(read) = in_flight.get_mut(&coalescing_key) {
                if picture_too_large(&tag, read.checked_length) {
                    drop(in_flight);
                    drop(endpoint);
                    self.deliver(generation, oversized_picture(tag));
                } else {
                    read.waiters.push(tag);
                }
                return;
            }
            let abandoned = Arc::new(AtomicBool::new(false));
            in_flight.insert(coalescing_key.clone(), ByteRead {
                waiters: vec![tag], checked_length: 0, abandoned: abandoned.clone(), _cancel: cancel,
            });
            abandoned
        };
        drop(endpoint);
        let this = self.clone();
        self.runtime.spawn(async move {
            let reply = tokio::select! {
                biased;
                _ = cancelled => return,
                reply = this.execute_get_bytes(url, auth, &cache_key, cached_etag, generation, &abandoned) => reply,
            };
            let read = {
                let mut reads = this.in_flight_bytes.lock().expect("in-flight lock");
                // An abandoned read must never take a replacement's waiters.
                if abandoned.load(Ordering::Relaxed) { return; }
                reads.remove(&coalescing_key)
            };
            if let Some(read) = read {
                this.deliver_all(generation, read.waiters, reply);
            }
        });
    }

    /// Detach a unique consumer. While any other consumer remains it still
    /// owns the original transfer. After the last leaves, a remount starts
    /// a fresh read even if the server is still sending the old response.
    pub fn abandon_bytes(&self, tag: &str) {
        self.in_flight_bytes.lock().expect("in-flight lock").retain(|_, read| {
            read.waiters.retain(|waiting| waiting != tag);
            if read.waiters.is_empty() {
                read.abandoned.store(true, Ordering::Relaxed);
                return false;
            }
            true
        });
    }

    /// Publish the crossing and detach exactly the waiters over their own
    /// limit in one critical section. Never call the sink under this lock.
    fn detach_oversized_pictures(&self, generation: u64, path: &str, abandoned: &AtomicBool, length: usize) -> bool {
        let key = (generation, path.to_owned());
        let (photos, keep) = {
            let mut reads = self.in_flight_bytes.lock().expect("in-flight lock");
            let Some(read) = reads.get_mut(&key) else { return false };
            if !std::ptr::eq(read.abandoned.as_ref(), abandoned) { return false; }
            read.checked_length = length;
            let (photos, others) = std::mem::take(&mut read.waiters).into_iter()
                .partition::<Vec<_>, _>(|tag| picture_too_large(tag, length));
            read.waiters = others;
            let keep = !read.waiters.is_empty();
            if !keep {
                abandoned.store(true, Ordering::Relaxed);
                reads.remove(&key);
            }
            (photos, keep)
        };
        for tag in photos {
            self.deliver(generation, oversized_picture(tag));
        }
        // A sink may have released the file while receiving a rejection.
        keep && !abandoned.load(Ordering::Relaxed)
    }

    async fn execute_get_bytes(
        &self,
        url: Url,
        auth: Option<HeaderValue>,
        cache_key: &str,
        mut cached_etag: Option<HeaderValue>,
        generation: u64,
        abandoned: &AtomicBool,
    ) -> ApiReply {
        let mut retried_miss = false;
        loop {
            let mut headers = auth_headers_with_value(auth.as_ref(), MEDIA_ACCEPT);
            if let Some(etag) = cached_etag.clone() {
                headers.insert(IF_NONE_MATCH, etag);
            }
            let response = match self.media.get(url.clone()).headers(headers).send().await {
                Err(error) if error.is_connect() && descriptor_exhausted(&error) => {
                    return ApiReply::PortraitSocketUnavailable { tag: String::new(), message: error.to_string() };
                }
                Err(error) => return ApiReply::Failed { tag: String::new(), message: error.to_string(), status: 0 },
                Ok(response) => response,
            };
            let status = response.status();
            let etag = response.headers().get(ETAG).cloned();
            if matches!(status.as_u16(), 401 | 403 | 404 | 410) || (status.is_success() && etag.is_none()) {
                let mut cache = self.bytes_etag.lock().expect("etag lock");
                if self.media_generation() == generation && !abandoned.load(Ordering::Relaxed) {
                    cache.remove(cache_key);
                }
            }
            if status == StatusCode::NOT_MODIFIED {
                let cached = {
                    let mut cache = self.bytes_etag.lock().expect("etag lock");
                    if !abandoned.load(Ordering::Relaxed) && self.media_generation() == generation
                        && cached_etag.is_some() && cache.etag(cache_key) == cached_etag
                    {
                        cache.hit(cache_key, etag)
                    } else {
                        None
                    }
                };
                if let Some(cached) = cached {
                    return ApiReply::Bytes {
                        tag: String::new(),
                        bytes: cached.bytes,
                        content_type: cached.content_type,
                    };
                }
                if !retried_miss && !abandoned.load(Ordering::Relaxed) && self.media_generation() == generation {
                    retried_miss = true;
                    cached_etag = None;
                    continue;
                }
                return ApiReply::Failed {
                    tag: String::new(),
                    message: http_status_text(status),
                    status: status.as_u16(),
                };
            }
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            if !status.is_success() {
                return ApiReply::Failed {
                    tag: String::new(), message: http_status_text(status), status: status.as_u16(),
                };
            }
            let mut response = response;
            let mut bytes = Vec::new();
            let mut limit = next_picture_limit(0);
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        if abandoned.load(Ordering::Relaxed) {
                            return ApiReply::Failed { tag: String::new(), message: "Cancelled".into(), status: 0 };
                        }
                        let length = bytes.len().saturating_add(chunk.len());
                        if length > limit {
                            if !self.detach_oversized_pictures(generation, cache_key, abandoned, length) {
                                return oversized_picture(String::new());
                            }
                            limit = next_picture_limit(length);
                        }
                        if length > bytes.capacity() {
                            let capacity = length.max(bytes.capacity().saturating_mul(2));
                            bytes.reserve_exact(capacity.min(limit) - bytes.len());
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(error) => return ApiReply::Failed {
                        tag: String::new(), message: error.to_string(), status: status.as_u16(),
                    },
                }
            }
            if let Some(etag) = etag {
                let mut cache = self.bytes_etag.lock().expect("etag lock");
                if self.media_generation() == generation && !abandoned.load(Ordering::Relaxed) {
                    if bytes.len() <= cache.max_item_bytes && bytes.len() <= cache.max_bytes {
                        cache.insert(
                            cache_key.to_owned(), etag,
                            CachedBytes { bytes: bytes.clone(), content_type: content_type.clone() },
                            bytes.len(),
                        );
                    } else {
                        cache.remove(cache_key);
                    }
                }
            }
            return ApiReply::Bytes { tag: String::new(), bytes, content_type };
        }
    }

    fn snapshot(&self) -> (Option<Url>, Option<HeaderValue>) {
        let endpoint = self.endpoint.read().expect("endpoint lock");
        (endpoint.base.clone(), endpoint.auth_header.clone())
    }

    fn deliver(&self, generation: u64, reply: ApiReply) {
        if generation == self.generation.load(Ordering::SeqCst) {
            (self.sink)(ReplyScope { client: Arc::downgrade(&self.generation), generation }, reply);
        }
    }

    fn deliver_all(&self, generation: u64, tags: Vec<String>, reply: ApiReply) {
        if generation != self.generation.load(Ordering::SeqCst) || tags.is_empty() {
            return;
        }
        // Check the final body too (including cache hits). Move it to the
        // last eligible consumer, even if bounded tags follow that waiter.
        let (length, last) = match &reply {
            ApiReply::Bytes { bytes, .. } => (bytes.len(), tags.iter().rposition(|tag| !picture_too_large(tag, bytes.len()))),
            _ => (0, Some(tags.len() - 1)),
        };
        let mut reply = Some(reply);
        for (index, tag) in tags.into_iter().enumerate() {
            if picture_too_large(&tag, length) {
                self.deliver(generation, oversized_picture(tag));
                continue;
            }
            let mut item = if Some(index) == last {
                reply.take().expect("reply present")
            } else {
                reply.as_ref().expect("reply present").clone()
            };
            // A single byte fetch may have both portrait and attachment
            // waiters. Preserve the ordinary error for every other caller.
            if !tag.starts_with("avatar:")
                && let ApiReply::PortraitSocketUnavailable { message, .. } = item
            {
                item = ApiReply::Failed { tag: String::new(), message, status: 0 };
            }
            match &mut item {
                ApiReply::PortraitSocketUnavailable { tag: t, .. }
                | ApiReply::Json { tag: t, .. }
                | ApiReply::NotModified { tag: t }
                | ApiReply::Bytes { tag: t, .. }
                | ApiReply::Failed { tag: t, .. } => *t = tag,
            }
            self.deliver(generation, item);
        }
    }

    fn record_traffic(&self, route: Option<&'static str>, bytes: u64) {
        if let Some(route) = route {
            let mut traffic = self.traffic.lock().expect("traffic lock");
            let entry = traffic.entry(route).or_default();
            entry.requests += 1;
            entry.bytes += bytes;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn send_json(
        &self, tag: &str, method: Method, path: &str, query: &[(&str, &str)],
        body: Body, timeout: Option<Duration>, tag_only: bool,
    ) {
        let tag = tag.to_owned();
        // Resolve and register against one installation. A concurrent
        // re-pair must never combine the old URL with a new bearer.
        let endpoint = self.endpoint.read().expect("endpoint lock");
        let generation = self.media_generation();
        let Some(mut url) = endpoint.base.as_ref().and_then(|base| resolve(base, path)) else {
            drop(endpoint);
            // i18n: error banner: no Host address is saved on this computer
            self.deliver(generation, ApiReply::Failed { tag, message: tr!("No Host endpoint is configured"), status: 0 });
            return;
        };
        if !query.is_empty() {
            url.query_pairs_mut().clear().extend_pairs(query);
        }
        let is_get = method == Method::GET;
        let timeout = timeout.filter(|t| !t.is_zero());
        let coalescing_key = (is_get && is_coalesceable_get(&url))
            .then(|| (generation, url.as_str().to_owned(), timeout, tag_only));
        if let Some(ref key) = coalescing_key {
            let mut in_flight = self.in_flight_json.lock().expect("in-flight lock");
            if let Some(waiters) = in_flight.get_mut(key) {
                waiters.push(tag);
                return;
            }
            in_flight.insert(key.clone(), vec![tag.clone()]);
        }
        let auth = endpoint.auth_header.clone();
        let read = is_get.then(|| self.begin_json_read(url.as_str(), tag_only));
        drop(endpoint);
        let this = self.clone();
        self.runtime.spawn(async move {
            let reply = if let Some(read) = read {
                this.execute_get_json(&tag, url, auth, generation, read, timeout, tag_only).await
            } else {
                this.execute_mutate_json(&tag, method, url, auth, body, timeout).await
            };
            if let Some(key) = coalescing_key {
                let waiters = this.in_flight_json.lock().expect("in-flight lock").remove(&key).unwrap_or_default();
                this.deliver_all(generation, waiters, reply);
            } else {
                this.deliver(generation, reply);
            }
        });
    }

}

/// A timeout says how long it waited; anything else is reqwest's own words.
fn request_error(error: &reqwest::Error, timeout: Option<Duration>) -> String {
    match timeout {
        // i18n: error banner and tooltips: a request to the Host timed out; {} is a number of seconds ("1.5")
        Some(timeout) if error.is_timeout() => tr!("The Host did not answer within {} s", timeout.as_secs_f32()),
        _ => error.to_string(),
    }
}

fn http_status_text(status: reqwest::StatusCode) -> String {
    match status.canonical_reason() {
        Some(reason) => format!("HTTP {} {reason}", status.as_u16()),
        None => format!("HTTP {}", status.as_u16()),
    }
}

/// The header the Host reads a client's name and contract from.
pub const CLIENT_HEADER: &str = "x-clarp-client";

/// `desktop/<version> contract=<n>` (core `render_spec::client_header`).
pub fn client_header() -> String {
    clarp_core::render_spec::client_header(env!("CARGO_PKG_VERSION"))
}

fn cached_client_header() -> Option<HeaderValue> {
    static VALUE: OnceLock<Option<HeaderValue>> = OnceLock::new();
    VALUE.get_or_init(|| HeaderValue::from_str(&client_header()).ok()).clone()
}

fn auth_headers_with_value(auth: Option<&HeaderValue>, accept: &'static str) -> HeaderMap {
    let mut headers = HeaderMap::with_capacity(3);
    headers.insert(ACCEPT, HeaderValue::from_static(accept));
    // Who this client is, for the Host's per-client tables (render_spec's
    // minimum client contract among them).
    if let Some(client) = cached_client_header() {
        headers.insert(CLIENT_HEADER, client);
    }
    if let Some(value) = auth {
        headers.insert(AUTHORIZATION, value.clone());
    }
    headers
}

pub(crate) fn auth_headers(token: &str, accept: &'static str) -> HeaderMap {
    let auth = (!token.is_empty())
        .then(|| HeaderValue::from_str(&format!("Bearer {token}")).ok())
        .flatten();
    auth_headers_with_value(auth.as_ref(), accept)
}

/// The turn-queue endpoints carry a top-level code alongside the Host's words.
fn queue_chip_error(body: &[u8], fallback: &str) -> String {
    let message = error_message(body, fallback);
    let Ok(object) = serde_json::from_slice::<Value>(body) else { return message };
    let Some(code) = object["code"].as_str() else { return message };
    format!("{message} [{code}]")
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod json_scope;

#[cfg(test)]
mod picture_pairing_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn remount_only_shares_a_read_while_another_consumer_still_owns_it() {
        // The current-thread runtime does not poll the HTTP tasks during
        // this synchronous sequence of mounts and removals.
        let client = ApiClient::new(Handle::current(), |_| {});
        client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
        let path = "/media/one";
        let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
        client.get_bytes("first", path);
        client.get_bytes("split", path);
        let old = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
        client.abandon_bytes("first");
        assert!(!old.load(Ordering::Relaxed));
        assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["split"]);
        client.abandon_bytes("split");
        assert!(old.load(Ordering::Relaxed));
        client.get_bytes("replacement", path);
        let reads = client.in_flight_bytes.lock().unwrap();
        assert_eq!(reads[&key].waiters, ["replacement"]);
        assert!(!Arc::ptr_eq(&reads[&key].abandoned, &old));
    }

    #[tokio::test]
    async fn the_inline_limit_cannot_cancel_a_shared_file_or_a_replacement() {
        let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let client = ApiClient::new(Handle::current(), move |reply| { let _ = sent.send(reply); });
        client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
        let path = "/media/large";
        let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
        client.get_bytes("transcript-image:inline:large", path);
        client.get_bytes("file", path);
        let old = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
        assert!(client.detach_oversized_pictures(key.0, &key.1, &old, MAX_INLINE_MEDIA_BYTES + 1));
        assert!(matches!(replies.try_recv(), Ok(ApiReply::Failed { tag, status: 413, .. })
            if tag == "transcript-image:inline:large"));
        assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["file"]);
        client.abandon_bytes("file");
        client.get_bytes("transcript-image:inline:new", path);
        assert!(!client.detach_oversized_pictures(key.0, &key.1, &old, MAX_INLINE_MEDIA_BYTES + 1));
        assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["transcript-image:inline:new"]);
        assert!(replies.try_recv().is_err());
    }

    fn rejected_picture(reply: ApiReply) -> String {
        let ApiReply::Failed { tag, status: 413, .. } = reply else { panic!("expected a size rejection") };
        tag
    }

    #[tokio::test]
    async fn a_late_picture_cannot_keep_an_oversized_file_read_alive() {
        let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
        client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
        let path = "/media/shared";
        let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
        let length = MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1;
        for tags in [["avatar:old", "transcript-image:inline:one"], ["transcript-image:inline:one", "avatar:old"]] {
            for tag in tags {
                client.get_bytes(tag, path);
            }
            client.get_bytes("file", path);
            let read = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
            client.abandon_bytes("avatar:old");
            assert!(client.detach_oversized_pictures(key.0, &key.1, &read, length));
            assert_eq!(rejected_picture(replies.try_recv().unwrap()), "transcript-image:inline:one");
            for tag in ["avatar:late", "transcript-image:inline:late"] {
                client.get_bytes(tag, path);
                assert_eq!(rejected_picture(replies.try_recv().unwrap()), tag);
            }
            assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["file"]);
            client.abandon_bytes("file");
            assert!(read.load(Ordering::Relaxed));
            assert!(client.in_flight_bytes.lock().unwrap().is_empty());
            assert!(replies.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn a_size_rejection_can_release_the_last_file_from_the_sink() {
        for late in [false, true] {
            let client = Arc::new_cyclic(|weak: &std::sync::Weak<ApiClient>| {
                let weak = weak.clone();
                ApiClient::new(Handle::current(), move |reply| {
                    let client = weak.upgrade().unwrap();
                    assert_eq!(rejected_picture(reply), "avatar:one");
                    assert!(client.endpoint.try_write().is_ok());
                    assert!(client.in_flight_bytes.try_lock().is_ok());
                    client.abandon_bytes("file");
                })
            });
            client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
            let path = "/media/shared";
            let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
            client.get_bytes("file", path);
            if !late {
                client.get_bytes("avatar:one", path);
            }
            let read = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
            assert_eq!(client.detach_oversized_pictures(key.0, &key.1, &read, MAX_PORTRAIT_BYTES + 1), late);
            if late {
                client.get_bytes("avatar:one", path);
            }
            assert!(read.load(Ordering::Relaxed));
            assert!(client.in_flight_bytes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn final_fanout_moves_the_body_only_to_eligible_waiters_in_either_order() {
        let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
        let generation = client.media_generation();
        let inline = "transcript-image:inline:one";
        let avatar = "avatar:one";
        let file = "transcript-image:full";
        for (tag, limit) in [(inline, MAX_INLINE_MEDIA_BYTES), (avatar, MAX_PORTRAIT_BYTES)] {
            assert!(!picture_too_large(tag, limit));
            assert!(picture_too_large(tag, limit + 1));
        }
        for tags in [[file, avatar, inline], [inline, avatar, file]] {
            let waiters = || tags.into_iter().map(str::to_owned).collect();
            client.deliver_all(generation, waiters(), ApiReply::Bytes {
                tag: String::new(), bytes: vec![42], content_type: "image/png".into(),
            });
            for expected in tags {
                assert!(matches!(replies.try_recv(), Ok(ApiReply::Bytes { tag, bytes, .. })
                    if tag == expected && bytes == [42]));
            }
            let bytes = vec![0; MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1];
            let original = bytes.as_ptr();
            client.deliver_all(generation, waiters(), ApiReply::Bytes {
                tag: String::new(), bytes, content_type: "image/png".into(),
            });
            for tag in tags {
                let reply = replies.try_recv().unwrap();
                if tag == file {
                    let ApiReply::Bytes { tag, bytes, .. } = reply else { panic!("missing file") };
                    assert_eq!(tag, file);
                    assert_eq!(bytes.as_ptr(), original, "no spare copy for a rejected waiter");
                } else {
                    assert_eq!(rejected_picture(reply), tag);
                }
            }
            assert!(replies.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn oversized_mixed_pictures_settle_before_eof_and_only_a_file_keeps_streaming() {
        for with_file in [false, true] {
            tokio::time::timeout(Duration::from_secs(10), async {
                let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
                let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
                client.set_endpoint(Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap(), "token");
                let path = "/media/large";
                let mut tags = ["avatar:one", "transcript-image:inline:one"];
                if with_file {
                    tags.reverse();
                }
                for tag in tags {
                    client.get_bytes(tag, path);
                }
                if with_file {
                    client.get_bytes("file", path);
                }
                let (mut stream, _) = server.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                // Withhold the tail until the two bounded waiters have settled.
                let length = MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1;
                let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", length + 4);
                stream.write_all(header.as_bytes()).await.unwrap();
                let block = vec![42; 64 * 1024];
                for offset in (0..length).step_by(block.len()) {
                    stream.write_all(&block[..block.len().min(length - offset)]).await.unwrap();
                }
                let mut failed = [rejected_picture(replies.recv().await.unwrap()), rejected_picture(replies.recv().await.unwrap())];
                failed.sort();
                tags.sort();
                assert_eq!(failed, tags);
                if with_file {
                    client.get_bytes("avatar:late", path);
                    assert_eq!(rejected_picture(replies.try_recv().unwrap()), "avatar:late");
                    stream.write_all(b"tail").await.unwrap();
                    let ApiReply::Bytes { tag, bytes, .. } = replies.recv().await.unwrap() else { panic!("missing file") };
                    assert_eq!(tag, "file");
                    assert_eq!(bytes.len(), length + 4);
                    assert!(bytes[..length].iter().all(|&b| b == 42));
                    assert_eq!(&bytes[length..], b"tail");
                } else {
                    assert!(matches!(stream.read(&mut [0u8; 1]).await, Ok(0) | Err(_)));
                }
                assert!(client.in_flight_bytes.lock().unwrap().is_empty());
                assert!(replies.try_recv().is_err());
            }).await.expect("picture waiters settled before the tail");
        }
    }

    #[tokio::test]
    async fn last_waiter_interrupts_an_active_body_read() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
            let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
            let client = ApiClient::new(Handle::current(), move |reply| { let _ = sent.send(reply); });
            client.set_endpoint(base, "token");
            client.get_bytes("transcript-image:inline:one", "/media/photo");
            client.get_bytes("poster", "/media/photo");
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\npartial").await.unwrap();
            client.abandon_bytes("transcript-image:inline:one");
            assert_eq!(client.in_flight_bytes.lock().unwrap().len(), 1);
            client.abandon_bytes("poster");
            // A mere delivery filter leaves this socket hanging until the
            // server finishes the body or the media timeout expires.
            assert!(matches!(stream.read(&mut [0u8; 1]).await, Ok(0) | Err(_)));
            assert!(replies.try_recv().is_err());
        }).await.expect("last consumer closed the stream");
    }

    #[tokio::test]
    async fn a_retired_download_cannot_seed_the_new_pairings_conditional_image_cache() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/media/photo", server.local_addr().unwrap())).unwrap();
        let client = ApiClient::new(Handle::current(), |_| {});
        client.set_endpoint(url.clone(), "first");
        let generation = client.media_generation();
        let (_, auth) = client.snapshot();
        let abandoned = AtomicBool::new(false);
        let fetch = client.execute_get_bytes(url.clone(), auth, url.as_str(), None, generation, &abandoned);
        let respond = async {
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            client.set_endpoint(url.clone(), "second");
            stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"same\"\r\nContent-Length: 3\r\n\r\nold").await.unwrap();
        };
        let (reply, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(fetch, respond)
        }).await.expect("image exchange");
        assert!(matches!(reply, ApiReply::Bytes { bytes, .. } if bytes.as_slice() == b"old"));
        assert!(client.bytes_etag.lock().unwrap().etag(url.as_str()).is_none());
    }
}
