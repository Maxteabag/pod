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

use crate::{USER_AGENT, by_agent};
use clarp_core::tr;

// i18n-screen: errors

pub mod connectors;
mod execute;
mod upload;
pub use upload::Upload;
mod focus;
mod host_update;
pub use host_update::{HostUpdateStart, HostUpdateStatus};
mod media_range;
mod own_host;
pub use own_host::{HostRefusal, OwnHost};
mod portrait_pressure;
pub use media_range::{MediaRange, MediaReadError};
pub(crate) use media_range::{MAX_PART, read_part, strong_etag};
pub use portrait_pressure::descriptor_exhausted;

const JSON_ACCEPT: &str = "application/json";
const MEDIA_ACCEPT: &str = "image/png,image/jpeg,image/webp,image/gif,image/*,*/*;q=0.5";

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
    focus: focus::Queue,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonMode {
    Normal,
    TagOnly,
    Fresh,
}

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
    scope: Arc<AtomicU64>,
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
    Upload(Upload),
    Recording(Upload, u64),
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
            scope: Arc::default(),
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

    /// Reconnecting with the same credentials preserves the event cursor.
    /// A new Host or sign-in must also discard events queued by the old one.
    pub fn scope(&self) -> u64 {
        self.scope.load(Ordering::SeqCst)
    }

    pub fn set_endpoint(&self, base: Url, token: &str) {
        let normalized = normalize_base(base);
        let auth_header = (!token.is_empty())
            .then(|| HeaderValue::from_str(&format!("Bearer {token}")).ok())
            .flatten();
        let mut endpoint = self.endpoint.write().expect("endpoint lock");
        let same = endpoint.base.as_ref() == Some(&normalized) && endpoint.auth_header == auth_header;
        endpoint.focus = Default::default();
        endpoint.base = Some(normalized);
        endpoint.auth_header = auth_header;
        // A generation cannot become visible with the old credential.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cancel_byte_reads();
        if !same {
            self.scope.fetch_add(1, Ordering::SeqCst);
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
        self.send_json(tag, Method::GET, path, query, Body::None, None, JsonMode::Normal);
    }

    /// A GET that fails with a timeout once `timeout` passes without the
    /// whole reply (body included).
    pub fn get_with_timeout(&self, tag: &str, path: &str, timeout: Duration) {
        self.send_json(tag, Method::GET, path, &[], Body::None, Some(timeout), JsonMode::Normal);
    }

    /// Verify an action against its own response, even if an older poll or click is pending.
    pub fn get_fresh_with_timeout(&self, tag: &str, path: &str, timeout: Duration) {
        self.send_json(tag, Method::GET, path, &[], Body::None, Some(timeout), JsonMode::Fresh);
    }

    /// A conditional GET that stores only the response's `ETag` (never a
    /// duplicate parsed JSON DOM) and answers `ApiReply::NotModified` on HTTP
    /// 304 so callers that already hold the applied state skip JSON decoding
    /// and state diffing altogether.
    pub fn get_if_modified_with_timeout(&self, tag: &str, path: &str, timeout: Duration) {
        self.send_json(tag, Method::GET, path, &[], Body::None, Some(timeout), JsonMode::TagOnly);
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
        self.send_json(tag, Method::POST, path, &[], Body::Json(body), timeout, JsonMode::Normal);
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

    pub fn patch_json(&self, tag: &str, path: &str, body: Value) {
        self.send_json(tag, Method::PATCH, path, &[], Body::Json(body), None, JsonMode::Normal);
    }

    pub fn put_json(&self, tag: &str, path: &str, body: Value) {
        self.send_json(tag, Method::PUT, path, &[], Body::Json(body), None, JsonMode::Normal);
    }

    pub fn delete(&self, tag: &str, path: &str) {
        self.send_json(tag, Method::DELETE, path, &[], Body::None, None, JsonMode::Normal);
    }

    /// A DELETE that says which run it means (a background job's
    /// `expected_generation`).
    pub fn delete_json(&self, tag: &str, path: &str, body: Value) {
        self.send_json(tag, Method::DELETE, path, &[], Body::Json(body), None, JsonMode::Normal);
    }

    pub fn post_bytes(&self, tag: &str, path: &str, body: Vec<u8>, content_type: &str, headers: &[(&str, &str)]) {
        let headers = headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let body = Body::Bytes { body, content_type: content_type.to_owned(), headers };
        self.send_json(tag, Method::POST, path, &[], body, None, JsonMode::Normal);
    }
}

mod byte_reads;
#[path = "modules.rs"]
pub mod modules;
#[path = "pulse_lab.rs"]
pub mod pulse_lab;
#[path = "provider.rs"]
pub mod provider;

impl ApiClient {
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
        body: Body, timeout: Option<Duration>, mode: JsonMode,
    ) {
        let tag = tag.to_owned();
        // Resolve and register against one installation. A concurrent
        // re-pair must never combine the old URL with a new bearer.
        let endpoint = self.endpoint.read().expect("endpoint lock");
        let generation = self.media_generation();
        let Some(mut url) = endpoint.base.as_ref().and_then(|base| resolve(base, path)) else {
            drop(endpoint);
            // i18n: error banner: no computer address is saved on this computer
            self.deliver(
                generation,
                ApiReply::Failed {
                    tag,
                    message: tr!("No computer address is set"),
                    status: 0,
                },
            );
            return;
        };
        if !query.is_empty() {
            url.query_pairs_mut().clear().extend_pairs(query);
        }
        let is_get = method == Method::GET;
        let timeout = timeout.filter(|t| !t.is_zero());
        let tag_only = mode == JsonMode::TagOnly;
        let coalescing_key = (is_get && mode != JsonMode::Fresh && is_coalesceable_get(&url))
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
        let read = is_get.then(|| match mode {
            JsonMode::Fresh => JsonRead { issued: 0, validator: None },
            _ => self.begin_json_read(url.as_str(), tag_only),
        });
        drop(endpoint);
        let this = self.clone();
        self.runtime.spawn(by_agent::acting_through(by_agent::acts(), async move {
            let reply = if let Some(read) = read {
                this.execute_get_json(&tag, url, auth, generation, read, timeout, mode).await
            } else if let Body::Recording(upload, duration) = body {
                this.execute_recording(&tag, url, auth, upload, duration).await
            } else if let Body::Upload(upload) = body {
                this.execute_upload(&tag, url, auth, upload).await
            } else {
                this.execute_mutate_json(&tag, method, url, auth, body, timeout).await
            };
            if let Some(key) = coalescing_key {
                let waiters = this.in_flight_json.lock().expect("in-flight lock").remove(&key).unwrap_or_default();
                this.deliver_all(generation, waiters, reply);
            } else {
                this.deliver(generation, reply);
            }
        }));
    }

}

/// A timeout says how long it waited; anything else is reqwest's own words.
fn request_error(error: &reqwest::Error, timeout: Option<Duration>) -> String {
    match timeout {
        // i18n: error banner and tooltips: a request to the computer timed out; {} is a number of seconds ("1.5")
        Some(timeout) if error.is_timeout() => tr!(
            "The computer did not answer within {} s",
            timeout.as_secs_f32()
        ),
        _ => error.to_string(),
    }
}

fn http_status_text(status: reqwest::StatusCode) -> String {
    match status.canonical_reason() {
        Some(reason) => format!("{} {reason}", status.as_u16()),
        None => status.as_u16().to_string(),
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
mod picture_pairing_tests;
