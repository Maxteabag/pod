//! Agent portraits (the Qt controller's `avatarSource`): the agent's own
//! avatar, else the Host's bundled portrait for its name, fetched once,
//! cropped square at its own resolution and cached on disk. The UI asks for
//! a session's file and gets None until it is there, and makes the round
//! portraits it draws from it (`clarp_core::media::round_portrait`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::{Change, Engine};

mod files;
#[cfg(test)]
mod identity_tests;
pub use files::PortraitFiles;

#[derive(Default)]
pub(crate) struct Avatars {
    /// session → the avatar URL its cached file is for
    urls: HashMap<String, String>,
    /// session → cached `file://` URL
    sources: HashMap<String, String>,
    /// session → the URL that failed (not asked for again)
    failures: HashMap<String, String>,
    requests: Requests,
    /// Server ID and credential scope. A saved identity can supply disk
    /// hits for an offline roster, but only /server-info enables writes.
    scope: Option<String>,
    downloads_enabled: bool,
    next: u64,
    revision: u64,
    /// Where portraits are cached; by default the Rust client's cache.
    directory: Option<std::path::PathBuf>,
    /// The portrait cropper's queue (started with the first portrait).
    rounder: Option<Sender<Round>>,
}

/// A Host can serve the same bundled portrait to many rows. Keep one
/// download and one crop for that URL until the last row changes away.
#[derive(Debug, PartialEq)]
struct Download {
    url: String,
    sessions: HashSet<String>,
    /// A new subscriber joined while an attempt was waiting for a socket.
    /// It should get one attempt even if the original deadline just passed.
    late: bool,
}

#[derive(Default)]
struct Requests {
    by_tag: HashMap<String, Download>,
    by_url: HashMap<String, String>,
    // Only descriptor failures enter this map. The timer carries a tag
    // so a later attempt must consult the current connection again.
    pressure: HashMap<String, Instant>,
}

impl Requests {
    fn join(&mut self, session: &str, url: &str) -> bool {
        let Some(tag) = self.by_url.get(url) else { return false };
        let Some(download) = self.by_tag.get_mut(tag) else { return false };
        if !download.sessions.contains(session) {
            download.sessions.insert(session.to_owned());
            download.late |= self.pressure.contains_key(tag);
        }
        true
    }

    fn insert(&mut self, tag: String, session: String, url: String) {
        debug_assert!(!self.by_url.contains_key(&url));
        self.by_url.insert(url.clone(), tag.clone());
        self.by_tag.insert(tag, Download { url, sessions: HashSet::from([session]), late: false });
    }

    fn remove(&mut self, tag: &str) -> Option<Download> {
        let download = self.by_tag.remove(tag)?;
        self.by_url.remove(&download.url);
        self.pressure.remove(tag);
        Some(download)
    }

    // A shared byte request stays live until its last consumer leaves.
    fn cancel(&mut self, session: &str, url: &str) -> Option<String> {
        let tag = self.by_url.get(url)?;
        let download = self.by_tag.get_mut(tag)?;
        download.sessions.remove(session);
        if !download.sessions.is_empty() {
            return None;
        }
        let tag = tag.clone();
        self.remove(&tag);
        Some(tag)
    }
}

impl Avatars {
    pub(crate) fn abandon_requests(&mut self) {
        self.requests = Requests::default();
        self.downloads_enabled = false;
    }

    fn change_host(&mut self, scope: Option<String>) {
        // Keep the counter monotonic across identities. Old byte, retry
        // and cropper messages may already be queued.
        self.abandon_requests();
        self.scope = scope;
        self.urls.clear();
        self.sources.clear();
        self.failures.clear();
    }

    fn forget(&mut self, session: &str) -> Option<String> {
        self.sources.remove(session);
        self.failures.remove(session);
        let old = self.urls.remove(session)?;
        self.requests.cancel(session, &old)
    }

    fn failed(&mut self, tag: &str) {
        let Some(Download { url, sessions, .. }) = self.requests.remove(tag) else { return };
        for session in sessions {
            if self.urls.get(&session) == Some(&url) {
                self.failures.insert(session, url.clone());
            }
        }
    }

    fn ready(&mut self, tag: &str, source: String) -> bool {
        let Some(Download { url, mut sessions, .. }) = self.requests.remove(tag) else { return false };
        // Another worker may have retried a URL that failed earlier.
        // Recover the other rows too, unless they now use another image.
        self.failures.retain(|session, failed| {
            if *failed != url {
                return true;
            }
            sessions.insert(session.clone());
            false
        });
        let mut changed = false;
        for session in sessions {
            if self.urls.get(&session) == Some(&url) {
                self.sources.insert(session, source.clone());
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
        }
        changed
    }
}

/// A downloaded portrait to crop square and write to `path`.
struct Round {
    tag: String,
    path: PathBuf,
    bytes: Vec<u8>,
}

/// A square portrait written to `path`, or why not.
pub(crate) struct Cached {
    tag: String,
    path: PathBuf,
    result: std::io::Result<()>,
}

impl Round {
    fn cache(self, files: &mut PortraitFiles) -> Cached {
        let Self { tag, path, bytes } = self;
        let result = match clarp_core::media::square_portrait(&bytes) {
            Some(portrait) => path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| files.save(&path, &portrait)),
            None => Err(std::io::Error::other(format!("not a readable image ({} bytes)", bytes.len()))),
        };
        Cached { tag, path, result }
    }
}

/// How often the rounder hands finished portraits over: each hand-over
/// rebuilds the chat list once.
const HAND_OVER: Duration = Duration::from_millis(100);

impl Engine {
    /// The endpoint has dropped its old byte reads. A saved server ID
    /// and the current credential can still locate existing portraits.
    pub(crate) fn await_avatar_identity(&mut self) {
        let saved = self.saved_hosts().into_iter().find(|host| {
            host.url == self.base_url && !host.server_id.is_empty() && !self.token.is_empty()
        });
        let scope = saved.map(|host| clarp_core::artifact_summary::scope(&host.server_id, &self.base_url, &self.token));
        self.set_avatar_scope(scope, false);
    }

    pub(crate) fn set_avatar_scope(&mut self, scope: Option<String>, verified: bool) {
        let avatars = &mut self.avatars;
        let changed = avatars.scope != scope;
        let enabled = verified && scope.is_some();
        // Wake rows that drew before identification, even if the snapshot
        // is unchanged. Repeated identical server-info keeps current work.
        let redraw = (changed && avatars.scope.is_some())
            || (!avatars.urls.is_empty() && (changed || (enabled && !avatars.downloads_enabled)));
        if changed {
            avatars.change_host(scope);
        } else if !enabled {
            avatars.abandon_requests();
        }
        avatars.downloads_enabled = enabled;
        if redraw {
            avatars.revision += 1;
            self.changes.push(Change::Avatars);
        }
    }

    /// Bumped when portraits arrive or their owner changes.
    pub fn avatar_revision(&self) -> u64 {
        self.avatars.revision
    }

    /// Caches portraits in `directory` instead (tests).
    pub fn set_portrait_directory(&mut self, directory: std::path::PathBuf) {
        self.avatars.directory = Some(directory);
    }

    fn portrait_root(&self) -> Option<std::path::PathBuf> {
        self.avatars.directory.clone().or_else(clarp_core::media::cache_dir)
    }

    fn portrait_path(&self, url: &str) -> Option<PathBuf> {
        let scope = self.avatars.scope.as_deref()?;
        let root = self.portrait_root()?;
        // Only the digest becomes a filename. Sized images and displayed
        // fallbacks also use this stem, including for ordered pairs.
        Some(clarp_core::media::portrait_cache_path(&root, &format!("{scope}\0{url}")))
    }

    fn portrait_on_disk(&self, url: &str) -> Option<String> {
        let path = self.portrait_path(url)?;
        if !path.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0) {
            return None;
        }
        url::Url::from_file_path(path).ok().map(|u| u.to_string())
    }

    /// The agent's cached portrait (`file://`), requesting it when missing.
    pub fn avatar_source(&mut self, session: &str) -> Option<String> {
        on_peer!(self.peer_mut(session), |engine, local| engine.avatar_source(local));
        let url = self.roster.find(session).map(|agent| {
            clarp_core::media::avatar_url(&agent.avatar_url, clarp_core::protocol::display_name(agent))
        }).unwrap_or_default();
        let avatars = &mut self.avatars;
        if url.is_empty() || avatars.urls.get(session) != Some(&url) {
            if let Some(tag) = avatars.forget(session) {
                self.api.abandon_bytes(&tag);
            }
            if url.is_empty() {
                return None;
            }
            avatars.urls.insert(session.to_owned(), url.clone());
        }
        // A fresh snapshot can beat /server-info at the same address. It
        // cannot borrow a saved Host's pixels or populate that Host's cache.
        if !avatars.downloads_enabled && self.roster_loaded {
            return None;
        }
        if let Some(source) = avatars.sources.get(session) {
            return Some(source.clone());
        }
        if avatars.failures.get(session) == Some(&url) || avatars.requests.join(session, &url) {
            return None;
        }
        if let Some(source) = self.portrait_on_disk(&url) {
            self.avatars.sources.insert(session.to_owned(), source.clone());
            return Some(source);
        }
        if !self.avatars.downloads_enabled {
            return None;
        }
        self.avatars.next += 1;
        let tag = format!("avatar:{}", self.avatars.next);
        self.avatars.requests.insert(tag.clone(), session.to_owned(), url.clone());
        self.api.get_bytes(&tag, &url);
        None
    }

    pub(crate) fn avatar_bytes(&mut self, tag: &str, bytes: &[u8], content_type: &str) -> bool {
        if !tag.starts_with("avatar:") {
            return false;
        }
        // The request stays listed until the portrait is cached, so it is
        // not asked for again meanwhile.
        let Some(Download { url, .. }) = self.avatars.requests.by_tag.get(tag) else { return true };
        let mime = clarp_core::media::mime(content_type);
        if bytes.is_empty() || bytes.len() > clarp_core::media::MAX_PORTRAIT_BYTES || !mime.starts_with("image/") {
            eprintln!("Engine: portrait is not an image ({mime}, {} bytes)", bytes.len());
            self.avatars.failed(tag);
            return true;
        }
        let Some(path) = self.portrait_path(url) else {
            eprintln!("Engine: no cache folder for portraits");
            self.avatars.failed(tag);
            return true;
        };
        // Checking and cropping a Host portrait (512 px) can take
        // milliseconds, a hundred of them at a first launch: one thread
        // does them in turn, leaving the UI thread and the other cores be.
        let round = Round { tag: tag.to_owned(), path, bytes: bytes.to_vec() };
        let rounder = self.avatars.rounder.get_or_insert_with(|| start_rounder(self.sender.clone(), self.wake.clone()));
        if let Err(error) = rounder.send(round) {
            eprintln!("Engine: the portrait rounder stopped");
            self.avatars.rounder = None;
            let round = error.0;
            self.avatars.requests.remove(&round.tag);
        }
        true
    }

    pub(crate) fn portrait_cached(&mut self, cached: Cached) {
        let Cached { tag, path, result } = cached;
        if !self.avatars.requests.by_tag.contains_key(&tag) {
            return;
        }
        if let Err(error) = result {
            eprintln!("Engine: could not cache {}: {error}", path.display());
            if clarp_net::descriptor_exhausted(&error) {
                self.avatars.requests.remove(&tag);
            } else {
                self.avatars.failed(&tag);
            }
            return;
        }
        let source = url::Url::from_file_path(&path).map(|u| u.to_string()).unwrap_or_default();
        if self.avatars.ready(&tag, source) {
            self.changes.push(Change::Avatars);
        }
    }

    /// The Host is live again: portraits and chat images that failed
    /// meanwhile (it was out of reach) are asked for again the next time a
    /// row draws them (the chats redraw on `Updates`).
    pub(crate) fn media_back_online(&mut self) {
        self.changes.push(Change::Updates);
        if !self.avatars.failures.is_empty() {
            self.avatars.failures.clear();
            self.avatars.revision += 1;
            self.changes.push(Change::Avatars);
        }
    }

    pub(crate) fn portrait_socket_unavailable(&mut self, tag: String) {
        let requests = &mut self.avatars.requests;
        if !requests.by_tag.contains_key(&tag) {
            return;
        }
        let elapsed = requests.pressure.entry(tag.clone()).or_insert_with(Instant::now).elapsed();
        if elapsed >= clarp_net::MEDIA_READ_TIMEOUT {
            // End this retry burst. The URL can still be valid on a
            // later draw, possibly already cached by another session.
            requests.remove(&tag);
        } else {
            // Allow one decoder hand-over for other sockets to finish.
            // Back off as long as the process is still out of descriptors.
            let delay = HAND_OVER.max(elapsed).min(clarp_net::MEDIA_READ_TIMEOUT - elapsed);
            self.after(delay, crate::Message::PortraitRetry(tag));
        }
    }

    pub(crate) fn retry_portrait(&mut self, tag: &str) {
        let requests = &self.avatars.requests;
        let Some(Download { sessions, url, late }) = requests.by_tag.get(tag) else { return };
        let Some(started) = requests.pressure.get(tag) else { return };
        let current = self.avatars.downloads_enabled && sessions.iter().any(|session| {
            !self.avatars.sources.contains_key(session) && self.roster.find(session).is_some_and(|agent| {
                clarp_core::media::avatar_url(&agent.avatar_url, clarp_core::protocol::display_name(agent)) == *url
            })
        });
        if !current {
            self.avatars.requests.remove(tag);
        } else if let Some(source) = self.portrait_on_disk(url) {
            // Another row with this URL may have filled the cache.
            if self.avatars.ready(tag, source) {
                self.changes.push(Change::Avatars);
            }
        } else if !*late && started.elapsed() >= clarp_net::MEDIA_READ_TIMEOUT {
            self.avatars.requests.remove(tag);
        } else {
            self.api.get_bytes(tag, url);
            if let Some(download) = self.avatars.requests.by_tag.get_mut(tag) {
                download.late = false;
            }
        }
    }

    pub(crate) fn avatar_failure(&mut self, tag: &str, detail: &str) -> bool {
        if !tag.starts_with("avatar:") {
            return false;
        }
        if self.avatars.requests.by_tag.contains_key(tag) {
            eprintln!("Engine: portrait failed: {detail}");
            self.avatars.failed(tag);
        }
        true
    }
}

/// The rounder thread: rounds what is queued, handing results over every
/// `HAND_OVER` and whenever the queue runs dry.
fn start_rounder(sender: Sender<crate::Message>, wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Sender<Round> {
    let (queue, rounds) = std::sync::mpsc::channel::<Round>();
    let hand_over = move |cached: &mut Vec<Cached>| {
        if !cached.is_empty() && sender.send(crate::Message::PortraitsCached(std::mem::take(cached))).is_ok() {
            wake();
        }
    };
    let spawned = std::thread::Builder::new().name("portrait-rounder".into()).spawn(move || {
        let mut files = PortraitFiles::default();
        while let Ok(first) = rounds.recv() {
            let (mut cached, mut since) = (Vec::new(), Instant::now());
            let mut next = Some(first);
            while let Some(round) = next {
                cached.push(round.cache(&mut files));
                if since.elapsed() >= HAND_OVER {
                    hand_over(&mut cached);
                    since = Instant::now();
                }
                next = rounds.try_recv().ok();
            }
            hand_over(&mut cached);
        }
    });
    if let Err(error) = spawned {
        eprintln!("Engine: no portrait rounder: {error}");
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obsolete_completions_leave_current_download_intact() {
        let mut requests = Requests::default();
        requests.insert("avatar:1".into(), "same".into(), "/a?v=1".into());
        assert!(requests.join("other", "/a?v=1"));
        assert!(!requests.join("other", "/a?v=2"));
        requests.pressure.insert("avatar:1".into(), Instant::now());
        assert_eq!(requests.cancel("same", "/a?v=1"), None);
        requests.insert("avatar:3".into(), "same".into(), "/a?v=2".into());
        assert_eq!(requests.by_tag["avatar:1"].sessions, HashSet::from(["other".into()]));
        assert!(requests.pressure.contains_key("avatar:1"));
        assert_eq!(requests.cancel("other", "/a?v=1").as_deref(), Some("avatar:1"));
        assert!(!requests.pressure.contains_key("avatar:1"));
        assert_eq!(requests.remove("avatar:1"), None);
        assert_eq!(requests.by_url["/a?v=2"], "avatar:3");
        assert_eq!(requests.remove("avatar:3"), Some(Download { url: "/a?v=2".into(), sessions: HashSet::from(["same".into()]), late: false }));
        assert!(requests.by_url.is_empty() && requests.by_tag.is_empty() && requests.pressure.is_empty());
    }

    #[test]
    fn portrait_failure_respects_changed_sources_and_retired_connections() {
        let mut cache = Avatars::default();
        let key = "/portrait".to_owned();
        cache.urls.insert("first".into(), key.clone());
        cache.urls.insert("second".into(), key.clone());
        cache.requests.insert("a".into(), "first".into(), key.clone());
        assert!(cache.requests.join("second", &key));
        assert_eq!(cache.forget("first"), None);
        cache.urls.insert("first".into(), "/changed".into());
        cache.failed("a");
        assert_eq!(cache.failures, HashMap::from([("second".into(), key.clone())]));
        assert!(cache.requests.by_tag.is_empty());

        cache.requests.insert("old".into(), "second".into(), key.clone());
        cache.abandon_requests();
        cache.requests.insert("new".into(), "second".into(), key.clone());
        assert!(!cache.ready("old", "file:///old".into()));
        assert!(cache.ready("new", "file:///new".into()));
        assert_eq!(cache.sources["second"], "file:///new");
        assert!(!cache.sources.contains_key("first"));
        assert!(cache.failures.is_empty());
    }

    #[test]
    fn portrait_recovery_reaches_the_workers_that_failed_earlier() {
        let mut cache = Avatars::default();
        let key = "/shared".to_owned();
        cache.urls.insert("first".into(), key.clone());
        cache.urls.insert("second".into(), key.clone());
        cache.failures.insert("first".into(), key.clone());
        cache.failures.insert("other".into(), "/other".into());
        cache.requests.insert("latest".into(), "second".into(), key);
        assert!(cache.ready("latest", "file:///shared".into()));
        assert_eq!(cache.sources["first"], cache.sources["second"]);
        assert_eq!(cache.revision, 1);
        assert_eq!(cache.failures, HashMap::from([("other".into(), "/other".into())]));
    }

    #[test]
    fn host_switch_invalidates_sources_failures_and_both_sides_of_inflight_lookup() {
        let mut avatars = Avatars { next: 17, scope: Some("first".into()), downloads_enabled: true, ..Avatars::default() };
        avatars.urls.insert("a".into(), "/face".into());
        avatars.sources.insert("a".into(), "file:///host-a".into());
        avatars.failures.insert("b".into(), "/missing".into());
        avatars.requests.insert("avatar:17".into(), "c".into(), "/pending".into());
        avatars.requests.pressure.insert("avatar:17".into(), Instant::now());
        avatars.change_host(Some("second".into()));
        assert!(avatars.urls.is_empty() && avatars.sources.is_empty() && avatars.failures.is_empty());
        assert!(avatars.requests.by_url.is_empty() && avatars.requests.pressure.is_empty());
        assert!(avatars.requests.remove("avatar:17").is_none());
        assert_eq!(avatars.next, 17);
        assert!(!avatars.downloads_enabled);
        assert_eq!(avatars.scope.as_deref(), Some("second"));
    }

    #[test]
    fn deferred_download_rechecks_file_ownership_expiry_and_current_url() {
        let config = crate::Config {
            base_url: "http://127.0.0.1:1".into(),
            token: "fixture".into(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        };
        let mut engine = Engine::new(config, || {}).unwrap();
        let root = std::env::temp_dir().join(format!("portrait-retry-{}", uuid::Uuid::new_v4()));
        let url = "/static/avatars/rachel.png";
        engine.set_portrait_directory(root.clone());
        engine.artifact_summary_server_info(serde_json::json!({"server_id":"first"}).as_object().unwrap());
        let snapshot = serde_json::json!({"agents":[{"session":"rachel","agent_id":"101","persona":"Rachel"}]});
        engine.roster.apply_snapshot(snapshot.as_object().unwrap());
        let register = |e: &mut Engine, tag: &str, path: &str| {
            e.avatars.urls.insert("rachel".into(), path.into());
            e.avatars.requests.insert(tag.into(), "rachel".into(), path.into());
            e.avatars.requests.pressure.insert(tag.into(), Instant::now() - clarp_net::MEDIA_READ_TIMEOUT);
        };

        register(&mut engine, "avatar:1", "/superseded");
        engine.retry_portrait("avatar:1");
        assert!(engine.avatars.failures.is_empty());
        assert!(engine.avatars.requests.by_tag.is_empty());

        register(&mut engine, "avatar:2", url);
        engine.retry_portrait("avatar:2");
        assert!(engine.avatars.failures.is_empty());
        assert!(engine.avatars.requests.by_url.is_empty());

        register(&mut engine, "avatar:expired", url);
        engine.portrait_socket_unavailable("avatar:expired".into());
        assert!(engine.avatars.failures.is_empty());
        assert!(engine.avatars.requests.pressure.is_empty());

        register(&mut engine, "avatar:late", url);
        assert!(engine.avatars.requests.join("new-reader", url));
        engine.retry_portrait("avatar:late");
        assert!(engine.avatars.requests.by_tag.contains_key("avatar:late"), "one attempt for the new subscriber");
        assert!(engine.avatars.requests.join("new-reader", url));
        assert!(!engine.avatars.requests.by_tag["avatar:late"].late, "redraws do not extend the deadline");
        engine.portrait_socket_unavailable("avatar:late".into());
        assert!(engine.avatars.requests.by_tag.is_empty(), "pressure still ends the retry burst");

        register(&mut engine, "avatar:3", url);
        let path = engine.portrait_path(url).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"cache hit").unwrap();
        engine.retry_portrait("avatar:3");
        assert_eq!(engine.avatars.revision, 1);
        assert!(engine.avatars.sources.contains_key("rachel"));
        assert!(engine.avatars.requests.by_tag.is_empty());
        assert!(engine.avatars.failures.is_empty());

        register(&mut engine, "avatar:4", url);
        engine.retry_portrait("avatar:4");
        assert_eq!(engine.avatars.revision, 1);
        assert!(engine.avatars.requests.pressure.is_empty());
        assert!(engine.avatars.failures.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
