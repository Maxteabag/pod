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

#[derive(Default)]
pub(crate) struct Avatars {
    /// session → the avatar URL its cached file is for
    urls: HashMap<String, String>,
    /// session → cached `file://` URL
    sources: HashMap<String, String>,
    /// session → the URL that failed (not asked for again)
    failures: HashMap<String, String>,
    /// One in-flight read and crop per Host-qualified URL. Several workers
    /// can use the same bundled portrait.
    requests: HashMap<String, String>,
    waiting: HashMap<String, HashSet<String>>,
    next: u64,
    revision: u64,
    /// Where portraits are cached; by default the Rust client's cache.
    directory: Option<std::path::PathBuf>,
    /// The portrait cropper's queue (started with the first portrait).
    rounder: Option<Sender<Round>>,
}

impl Avatars {
    pub(crate) fn reset_reads(&mut self) {
        self.requests.clear();
        self.waiting.clear();
    }

    fn finish(&mut self, tag: &str) -> Option<(String, HashSet<String>)> {
        let key = self.requests.remove(tag)?;
        let mut sessions = self.waiting.remove(&key)?;
        sessions.retain(|s| self.urls.get(s) == Some(&key));
        Some((key, sessions))
    }

    fn failed(&mut self, tag: &str) {
        if let Some((key, sessions)) = self.finish(tag) {
            for session in sessions {
                self.failures.insert(session, key.clone());
            }
        }
    }

    fn ready(&mut self, tag: &str) -> Option<HashSet<String>> {
        let (key, mut sessions) = self.finish(tag)?;
        // A later worker can retry a portrait after the first subscribers
        // failed. Let those rows share the recovery without a reconnect.
        self.failures.retain(|session, failed| {
            if *failed != key { return true; }
            if self.urls.get(session) == Some(&key) {
                sessions.insert(session.clone());
            }
            false
        });
        Some(sessions)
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
    result: Result<(), String>,
}

/// How often the rounder hands finished portraits over: each hand-over
/// rebuilds the chat list once.
const HAND_OVER: Duration = Duration::from_millis(100);

impl Engine {
    /// Bumped whenever a portrait arrives.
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

    /// The agent's cached portrait (`file://`), requesting it when missing.
    pub fn avatar_source(&mut self, session: &str) -> Option<String> {
        on_peer!(self.peer_mut(session), |engine, local| engine.avatar_source(local));
        let agent = self.roster.find(session)?;
        let url = clarp_core::media::avatar_url(&agent.avatar_url, clarp_core::protocol::display_name(agent));
        let avatars = &mut self.avatars;
        if url.is_empty() {
            avatars.urls.remove(session);
            avatars.sources.remove(session);
            return None;
        }
        let key = format!("{}{url}", self.base_url);
        if avatars.urls.get(session) != Some(&key) {
            avatars.urls.insert(session.to_owned(), key.clone());
            avatars.sources.remove(session);
            avatars.failures.remove(session);
        }
        if let Some(source) = avatars.sources.get(session) {
            return Some(source.clone());
        }
        if avatars.failures.get(session) == Some(&key) {
            return None;
        }
        if let Some(waiting) = avatars.waiting.get_mut(&key) {
            if !waiting.contains(session) {
                waiting.insert(session.to_owned());
            }
            return None;
        }
        let cached = self
            .portrait_root()
            .map(|root| clarp_core::media::portrait_cache_path(&root, &key))
            .filter(|path| path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0));
        if let Some(path) = cached {
            let source = url::Url::from_file_path(&path).map(|u| u.to_string()).unwrap_or_default();
            self.avatars.sources.insert(session.to_owned(), source.clone());
            return Some(source);
        }
        self.avatars.next += 1;
        let tag = format!("avatar:{}", self.avatars.next);
        self.avatars.waiting.insert(key.clone(), HashSet::from([session.to_owned()]));
        self.avatars.requests.insert(tag.clone(), key);
        self.api.get_bytes(&tag, &url);
        None
    }

    pub(crate) fn avatar_bytes(&mut self, tag: &str, bytes: &[u8], content_type: &str) -> bool {
        if !tag.starts_with("avatar:") {
            return false;
        }
        // The request stays listed until the portrait is cached, so it is
        // not asked for again meanwhile.
        let Some(key) = self.avatars.requests.get(tag) else { return true };
        let mime = clarp_core::media::mime(content_type);
        if bytes.is_empty() || bytes.len() > clarp_core::media::MAX_PORTRAIT_BYTES || !mime.starts_with("image/") {
            eprintln!("Engine: unreadable portrait ({mime}, {} bytes)", bytes.len());
            self.avatars.failed(tag);
            return true;
        }
        let Some(path) = self.portrait_root().map(|root| clarp_core::media::portrait_cache_path(&root, key))
        else {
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
            let _ = self.avatars.finish(&round.tag);
        }
        true
    }

    pub(crate) fn portrait_cached(&mut self, cached: Cached) {
        let Cached { tag, path, result } = cached;
        if let Err(error) = result {
            if !self.avatars.requests.contains_key(&tag) { return; }
            eprintln!("Engine: could not cache {}: {error}", path.display());
            self.avatars.failed(&tag);
            return;
        }
        let Some(sessions) = self.avatars.ready(&tag) else { return };
        if !sessions.is_empty() {
            let source = url::Url::from_file_path(&path).map(|u| u.to_string()).unwrap_or_default();
            for session in sessions {
                self.avatars.sources.insert(session, source.clone());
            }
            self.avatars.revision += 1;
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

    pub(crate) fn avatar_failure(&mut self, tag: &str, detail: &str) -> bool {
        if !tag.starts_with("avatar:") {
            return false;
        }
        if self.avatars.requests.contains_key(tag) {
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
        while let Ok(first) = rounds.recv() {
            let (mut cached, mut since) = (Vec::new(), Instant::now());
            let mut next = Some(first);
            while let Some(Round { tag, path, bytes }) = next {
                let result = match clarp_core::media::square_portrait(&bytes) {
                    Some(portrait) => clarp_core::media::cache_portrait(&path, &portrait)
                        .map_err(|e| e.to_string()),
                    None => Err(format!("not a readable image ({} bytes)", bytes.len())),
                };
                cached.push(Cached { tag, path, result });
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
    fn portrait_failure_respects_changed_sources_and_retired_connections() {
        let mut cache = Avatars::default();
        let key = "host-a/portrait".to_owned();
        cache.urls.insert("first".into(), key.clone());
        cache.urls.insert("second".into(), key.clone());
        cache.requests.insert("a".into(), key.clone());
        cache.waiting.insert(key.clone(), HashSet::from(["first".into(), "second".into()]));
        cache.urls.insert("first".into(), "host-b/portrait".into());
        cache.failed("a");
        assert_eq!(cache.failures, HashMap::from([("second".into(), key.clone())]));
        assert!(cache.waiting.is_empty());

        cache.requests.insert("old".into(), key.clone());
        cache.waiting.insert(key.clone(), HashSet::from(["second".into()]));
        cache.reset_reads();
        cache.requests.insert("new".into(), key.clone());
        cache.waiting.insert(key.clone(), HashSet::from(["second".into()]));
        assert!(cache.finish("old").is_none());
        assert_eq!(cache.finish("new"), Some((key, HashSet::from(["second".into()]))));
    }

    #[test]
    fn portrait_recovery_reaches_the_workers_that_failed_earlier() {
        let mut cache = Avatars::default();
        let key = "one/portrait".to_owned();
        cache.urls.insert("first".into(), key.clone());
        cache.urls.insert("second".into(), key.clone());
        cache.failures.insert("first".into(), key.clone());
        cache.failures.insert("other".into(), "two/portrait".into());
        cache.requests.insert("latest".into(), key.clone());
        cache.waiting.insert(key, HashSet::from(["second".into()]));
        assert_eq!(cache.ready("latest"), Some(HashSet::from(["first".into(), "second".into()])));
        assert_eq!(cache.failures, HashMap::from([("other".into(), "two/portrait".into())]));
    }
}
