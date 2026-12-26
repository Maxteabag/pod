//! Durable transcript rows kept between runs (C++ `TranscriptCache`), so a
//! chat opens with its history before the Host answers. One file per Host
//! and session, named by digest; the envelope names both, so a file never
//! restores into another Host's chat. Every entry is refetched when missing,
//! so writes are an atomic replace, not a synced save.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::conversation::CacheData;
use crate::json::Object;
use crate::protocol::Message;

static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

// Register on the caller's thread, before queuing the write. A permission
// change or a newer save can then retire an older worker even if that
// worker hasn't started. Hold the lock only for publication and removal.
static PENDING: LazyLock<Mutex<HashMap<PathBuf, (String, u64)>>> = LazyLock::new(Mutex::default);

struct Pending {
    path: PathBuf,
    id: u64,
}

impl Pending {
    fn new(path: PathBuf, writer: &CacheWriter) -> Self {
        let id = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut pending = PENDING.lock().expect("cache writes");
        if !writer.is_retired() {
            pending.insert(path.clone(), (writer.base_url.clone(), id));
        }
        Self { path, id }
    }

    fn publish(&self, temporary: &Path, committed: impl FnOnce()) -> std::io::Result<()> {
        let pending = PENDING.lock().expect("cache writes");
        if pending.get(&self.path).is_some_and(|(_, id)| *id == self.id) {
            std::fs::rename(temporary, &self.path)?;
            committed();
            Ok(())
        } else {
            std::fs::remove_file(temporary)
        }
    }

    fn invalidate(path: &Path) {
        let mut pending = PENDING.lock().expect("cache writes");
        pending.remove(path);
        if let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("TranscriptCache: could not remove {}: {error}", path.display());
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut pending = PENDING.lock().expect("cache writes");
        if pending.get(&self.path).is_some_and(|(_, id)| *id == self.id) {
            pending.remove(&self.path);
        }
    }
}

pub const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;
pub const SAVE_DELAY_MS: u64 = 250;

#[derive(Debug, Clone)]
pub struct TranscriptCache {
    root: PathBuf,
    writers: Arc<Mutex<HashMap<String, Weak<Staging>>>>,
}

/// Capture when a connection opens, before dispatching any deferred work.
/// Saves through a retired writer are discarded.
#[derive(Debug)]
pub struct CacheWriter {
    cache: TranscriptCache,
    base_url: String,
    staging: Arc<Staging>,
    retired: AtomicBool,
}

/// Overlapping writes for this key share one temporary name so Forget
/// can revoke even a rename about to run.
#[derive(Debug)]
struct Staging {
    temporary: PathBuf,
    retired: AtomicBool,
    writing: Mutex<()>,
}

impl TranscriptCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), writers: Default::default() }
    }

    /// Acquire on the same thread that calls `forget_host`, then move the
    /// writer to workers. Clones of the cache share retirement by key.
    pub fn writer(&self, base_url: &str) -> CacheWriter {
        let mut writers = self.writers.lock().expect("cache writers");
        let entry = writers.entry(base_url.to_owned()).or_default();
        let staging = entry.upgrade().unwrap_or_else(|| {
            let staging = Arc::new(Staging {
                temporary: self.root.join(format!("transcript.tmp.{}", uuid::Uuid::new_v4())),
                retired: AtomicBool::new(false),
                writing: Mutex::new(()),
            });
            *entry = Arc::downgrade(&staging);
            staging
        });
        CacheWriter { cache: self.clone(), base_url: base_url.to_owned(), staging, retired: AtomicBool::new(false) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, base_url: &str, session: &str) -> PathBuf {
        let digest: String = Sha256::digest(format!("{base_url}\0{session}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        self.root.join(format!("{digest}.json"))
    }

    /// The saved snapshot, or empty when there is none that fits.
    pub fn load(&self, base_url: &str, session: &str) -> Object {
        if base_url.is_empty() || session.is_empty() {
            return Object::new();
        }
        let path = self.path_for(base_url, session);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size == 0 || size > MAX_CACHE_BYTES {
            return Object::new();
        }
        let Ok(Value::Object(envelope)) = std::fs::read(&path).map_err(|_| ()).and_then(|b| serde_json::from_slice(&b).map_err(|_| ())) else {
            return Object::new();
        };
        let matches = envelope.get("schema").and_then(Value::as_i64) == Some(1)
            && envelope.get("base_url").and_then(Value::as_str) == Some(base_url)
            && envelope.get("session").and_then(Value::as_str) == Some(session);
        if !matches {
            return Object::new();
        }
        envelope.get("snapshot").and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// Every chat cached for `base_url`, as (session, snapshot), by
    /// session; none when nothing was cached yet.
    pub fn all(&self, base_url: &str) -> Result<Vec<(String, Object)>, String> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("{}: {error}", self.root.display())),
        };
        let mut chats = Vec::new();
        for entry in entries {
            let path = entry.map_err(|e| format!("{}: {e}", self.root.display()))?.path();
            if path.extension().is_none_or(|e| e != "json") || std::fs::metadata(&path).map_or(0, |m| m.len()) > MAX_CACHE_BYTES {
                continue;
            }
            let Ok(Value::Object(envelope)) = std::fs::read(&path).map_err(|_| ()).and_then(|b| serde_json::from_slice(&b).map_err(|_| ())) else {
                continue;
            };
            let session = envelope.get("session").and_then(Value::as_str).unwrap_or_default();
            if envelope.get("schema").and_then(Value::as_i64) != Some(1) || envelope.get("base_url").and_then(Value::as_str) != Some(base_url) || session.is_empty() {
                continue;
            }
            if let Some(snapshot) = envelope.get("snapshot").and_then(Value::as_object) {
                chats.push((session.to_owned(), snapshot.clone()));
            }
        }
        chats.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(chats)
    }

    pub fn save(&self, base_url: &str, session: &str, snapshot: &Object) -> Result<(), String> {
        if base_url.is_empty() || session.is_empty() || snapshot.is_empty() {
            return Err("nothing to cache".into());
        }
        let writer = self.writer(base_url);
        let mut bytes = Vec::with_capacity(256);
        bytes.extend_from_slice(br#"{"schema":1,"base_url":"#);
        serde_json::to_writer(&mut bytes, base_url).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","session":"#);
        serde_json::to_writer(&mut bytes, session).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","snapshot":"#);
        serde_json::to_writer(&mut bytes, snapshot).map_err(|e| e.to_string())?;
        bytes.push(b'}');
        if bytes.len() as u64 > MAX_CACHE_BYTES {
            return Err("transcript too large to cache".into());
        }
        let path = self.path_for(base_url, session);
        writer.write_atomic(&path, &bytes)
    }

    /// Streams durable [`CacheData`] directly into JSON bytes without
    /// constructing an intermediate `serde_json::Value` tree per message.
    pub fn save_cache_data(&self, base_url: &str, session: &str, data: &CacheData) -> Result<(), String> {
        self.writer(base_url).save_cache_data(session, data)
    }

    pub fn prepare_chat_save(self, host: String, session: String, data: CacheData) -> impl FnOnce() -> Result<(), String> {
        Arc::new(self.writer(&host)).prepare_chat_save(session, data, || {})
    }

    pub fn prepare_roster_save(self, host: String, snapshot: Object) -> impl FnOnce() -> Result<(), String> {
        Arc::new(self.writer(&host)).prepare_roster_save(snapshot, || {})
    }
}

impl CacheWriter {
    /// Stop this connection's queued saves without erasing offline copies
    /// or revoking another connection. A rename already committing holds
    /// the shared staging lock, so it cannot overwrite the next writer.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire) || self.staging.retired.load(Ordering::Acquire)
    }

    pub fn save_cache_data(&self, session: &str, data: &CacheData) -> Result<(), String> {
        self.save_cache_data_with_commit(session, data, || {})
    }

    /// Publish file ownership only for an actual rename. An abandoned writer
    /// also returns success, but leaves the previous owner's file untouched.
    /// The callback runs before the next writer can replace the same file.
    pub fn save_cache_data_with_commit(
        &self, session: &str, data: &CacheData, committed: impl FnOnce(),
    ) -> Result<(), String> {
        let pending = Pending::new(self.cache.path_for(&self.base_url, session), self);
        self.write_chat(&pending, session, data, committed)
    }

    /// Reserve the path before leaving the engine thread, while this chat is still visible.
    pub fn prepare_chat_save(
        self: Arc<Self>, session: String, data: CacheData, committed: impl FnOnce(),
    ) -> impl FnOnce() -> Result<(), String> {
        let pending = Pending::new(self.cache.path_for(&self.base_url, &session), &self);
        move || self.write_chat(&pending, &session, &data, committed)
    }

    fn write_chat(&self, pending: &Pending, session: &str, data: &CacheData, committed: impl FnOnce()) -> Result<(), String> {
        if self.is_retired() {
            return Ok(());
        }
        let base_url = self.base_url.as_str();
        if base_url.is_empty() || session.is_empty() {
            return Err("nothing to cache".into());
        }
        let mut bytes = Vec::with_capacity(data.turns.len().saturating_mul(256) + 256);
        bytes.extend_from_slice(br#"{"schema":1,"base_url":"#);
        serde_json::to_writer(&mut bytes, base_url).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","session":"#);
        serde_json::to_writer(&mut bytes, session).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","snapshot":{"conversation_id":"#);
        serde_json::to_writer(&mut bytes, &data.conversation_id).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","turns":["#);
        for (i, message) in data.turns.iter().enumerate() {
            if i > 0 {
                bytes.push(b',');
            }
            write_message_json(&mut bytes, message)?;
        }
        bytes.extend_from_slice(br#"],"latest_revision":"#);
        serde_json::to_writer(&mut bytes, &data.latest_revision).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","has_more":"#);
        bytes.extend_from_slice(if data.has_more { b"true" } else { b"false" });
        if let Some(echo) = &data.coordination {
            bytes.extend_from_slice(br#","coordination":"#);
            serde_json::to_writer(&mut bytes, echo).map_err(|e| e.to_string())?;
            if let Some(after) = &data.hidden_after {
                bytes.extend_from_slice(br#","hidden_after":"#);
                serde_json::to_writer(&mut bytes, after).map_err(|e| e.to_string())?;
            }
        }
        bytes.extend_from_slice(b"}}");
        if bytes.len() as u64 > MAX_CACHE_BYTES {
            return Err("transcript too large to cache".into());
        }
        self.write_committed(pending, &bytes, committed)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        self.write_committed(&Pending::new(path.to_owned(), self), bytes, || {})
    }

    fn write_committed(&self, pending: &Pending, bytes: &[u8], committed: impl FnOnce()) -> Result<(), String> {
        self.write_with(&pending.path, bytes, |from, _| pending.publish(from, committed))
    }

    fn write_with(&self, path: &Path, bytes: &[u8], rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> Result<(), String> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        // Forget never takes this lock. Serialization stays outside it.
        let _writing = self.staging.writing.lock().expect("cache staging");
        if self.is_retired() {
            return Ok(());
        }
        let root = self.cache.root();
        std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
        let temporary = &self.staging.temporary;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        // Only clean up a file we actually created.
        let mut file = options.open(temporary).map_err(|e| format!("{}: {e}", temporary.display()))?;
        let written = file.write_all(bytes);
        drop(file);
        if self.is_retired() {
            return self.staging.discard_temporary();
        }
        let written = written.and_then(|()| rename(temporary, path));
        if let Err(error) = written {
            if let Err(cleanup) = self.staging.discard_temporary() {
                return Err(format!("{}: {error}; and {cleanup}", path.display()));
            }
            if self.is_retired() && error.kind() == std::io::ErrorKind::NotFound {
                return Ok(());
            }
            return Err(format!("{}: {error}", path.display()));
        }
        Ok(())
    }
}

impl Staging {
    fn discard_temporary(&self) -> Result<(), String> {
        if let Err(error) = std::fs::remove_file(&self.temporary)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {error}", self.temporary.display()));
        }
        Ok(())
    }
}

impl TranscriptCache {
    /// Removes everything cached for `base_url`: every chat and its agent
    /// list. Forgetting a Host's sign-in leaves none of its words on disk.
    pub fn forget_host(&self, base_url: &str) {
        PENDING.lock().expect("cache writes")
            .retain(|path, (host, _)| host.as_str() != base_url || path.parent() != Some(self.root.as_path()));
        // Unlink the source before listing destinations. If rename won, the
        // scan sees its result. Otherwise the retired worker cannot publish,
        // even if it had passed its last check. A new writer has a new name.
        let staging = self.writers.lock().expect("cache writers").remove(base_url);
        if let Some(staging) = staging.and_then(|s| s.upgrade()) {
            staging.retired.store(true, Ordering::Release);
            if let Err(error) = staging.discard_temporary() {
                eprintln!("TranscriptCache: could not discard {error}");
            }
        }
        let sessions = self.all(base_url).unwrap_or_else(|error| {
            eprintln!("TranscriptCache: could not list {base_url}: {error}");
            Vec::new()
        });
        for (session, _) in sessions {
            self.remove(base_url, &session);
        }
        self.remove_roster(base_url);
    }

    pub fn remove_roster(&self, base_url: &str) {
        Pending::invalidate(&self.roster_path_for(base_url));
    }

    pub fn remove(&self, base_url: &str, session: &str) {
        Pending::invalidate(&self.path_for(base_url, session));
    }

    fn roster_path_for(&self, base_url: &str) -> PathBuf {
        let digest: String = Sha256::digest(format!("{base_url}\0__roster__").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        self.root.join(format!("roster-{digest}.roster"))
    }

    /// The last `/agents/snapshot` cached for `base_url`, so the agent list
    /// and open panes appear on Frame 1 before the Host answers.
    pub fn load_roster(&self, base_url: &str) -> Object {
        if base_url.is_empty() {
            return Object::new();
        }
        let path = self.roster_path_for(base_url);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size == 0 || size > MAX_CACHE_BYTES {
            return Object::new();
        }
        let Ok(Value::Object(envelope)) = std::fs::read(&path).map_err(|_| ()).and_then(|b| serde_json::from_slice(&b).map_err(|_| ())) else {
            return Object::new();
        };
        let matches = envelope.get("schema").and_then(Value::as_i64) == Some(1)
            && envelope.get("base_url").and_then(Value::as_str) == Some(base_url);
        if !matches {
            return Object::new();
        }
        envelope.get("snapshot").and_then(Value::as_object).cloned().unwrap_or_default()
    }

    pub fn save_roster(&self, base_url: &str, snapshot: &Object) -> Result<(), String> {
        self.writer(base_url).save_roster(snapshot)
    }
}

impl CacheWriter {
    pub fn save_roster(&self, snapshot: &Object) -> Result<(), String> {
        self.save_roster_with_commit(snapshot, || {})
    }

    /// Keep the roster and its message previews bound to the sign-in that
    /// actually replaced the file, including when a queued writer retires.
    pub fn save_roster_with_commit(&self, snapshot: &Object, committed: impl FnOnce()) -> Result<(), String> {
        let pending = Pending::new(self.cache.roster_path_for(&self.base_url), self);
        self.write_roster(&pending, snapshot, committed)
    }

    pub fn prepare_roster_save(
        self: Arc<Self>, snapshot: Object, committed: impl FnOnce(),
    ) -> impl FnOnce() -> Result<(), String> {
        let pending = Pending::new(self.cache.roster_path_for(&self.base_url), &self);
        move || self.write_roster(&pending, &snapshot, committed)
    }

    fn write_roster(&self, pending: &Pending, snapshot: &Object, committed: impl FnOnce()) -> Result<(), String> {
        if self.is_retired() {
            return Ok(());
        }
        let base_url = self.base_url.as_str();
        if base_url.is_empty() || snapshot.is_empty() {
            return Err("nothing to cache".into());
        }
        let mut bytes = Vec::with_capacity(256);
        bytes.extend_from_slice(br#"{"schema":1,"base_url":"#);
        serde_json::to_writer(&mut bytes, base_url).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(br#","snapshot":"#);
        serde_json::to_writer(&mut bytes, snapshot).map_err(|e| e.to_string())?;
        bytes.push(b'}');
        if bytes.len() as u64 > MAX_CACHE_BYTES {
            return Err("roster snapshot too large to cache".into());
        }
        self.write_committed(pending, &bytes, committed)
    }
}

fn write_message_json(bytes: &mut Vec<u8>, m: &Message) -> Result<(), String> {
    fn str_field(bytes: &mut Vec<u8>, prefix: &[u8], value: &str) -> Result<(), String> {
        bytes.extend_from_slice(prefix);
        serde_json::to_writer(bytes, value).map_err(|e| e.to_string())
    }
    str_field(bytes, br#"{"id":"#, &m.id)?;
    str_field(bytes, br#","role":"#, &m.role)?;
    str_field(bytes, br#","text":"#, &m.text)?;
    str_field(bytes, br#","timestamp":"#, &m.timestamp)?;
    bytes.extend_from_slice(br#","revision":"#);
    serde_json::to_writer(&mut *bytes, &m.revision).map_err(|e| e.to_string())?;
    str_field(bytes, br#","kind":"#, &m.kind)?;
    str_field(bytes, br#","tool_name":"#, &m.tool_name)?;
    str_field(bytes, br#","origin":"#, &m.origin)?;
    str_field(bytes, br#","sender_name":"#, &m.sender_name)?;
    str_field(bytes, br#","sender_agent_id":"#, &m.sender_agent_id)?;
    str_field(bytes, br#","sender_session":"#, &m.sender_session)?;
    str_field(bytes, br#","reply_to_agent_id":"#, &m.reply_to_agent_id)?;
    str_field(bytes, br#","reply_to_name":"#, &m.reply_to_name)?;
    str_field(bytes, br#","reply_to_session":"#, &m.reply_to_session)?;
    str_field(bytes, br#","delivery":"#, &m.delivery)?;
    str_field(bytes, br#","trace_id":"#, &m.trace_id)?;
    str_field(bytes, br#","category":"#, &m.category)?;
    bytes.extend_from_slice(br#","automated":"#);
    bytes.extend_from_slice(if m.automated { b"true" } else { b"false" });
    bytes.extend_from_slice(br#","activity_count":"#);
    serde_json::to_writer(&mut *bytes, &m.activity_count).map_err(|e| e.to_string())?;
    str_field(bytes, br#","failure_kind":"#, &m.failure_kind)?;
    bytes.extend_from_slice(br#","tool_details_available":"#);
    bytes.extend_from_slice(if m.tool_details_available { b"true" } else { b"false" });
    bytes.extend_from_slice(br#","delivery_failed":"#);
    bytes.extend_from_slice(if m.delivery_failed { b"true" } else { b"false" });
    bytes.extend_from_slice(br#","tools":"#);
    serde_json::to_writer(&mut *bytes, &m.tools).map_err(|e| e.to_string())?;
    bytes.extend_from_slice(br#","display_cells":"#);
    serde_json::to_writer(&mut *bytes, &m.display_cells).map_err(|e| e.to_string())?;
    bytes.extend_from_slice(br#","hidden_before":"#);
    serde_json::to_writer(&mut *bytes, &m.hidden_before).map_err(|e| e.to_string())?;
    str_field(bytes, br#","view":"#, &m.view)?;
    bytes.extend_from_slice(br#","session_rows":"#);
    serde_json::to_writer(&mut *bytes, &m.session_rows).map_err(|e| e.to_string())?;
    for (key, value) in crate::conversation::outcome_to_json(m) {
        bytes.push(b',');
        serde_json::to_writer(&mut *bytes, &key).map_err(|e| e.to_string())?;
        bytes.push(b':');
        serde_json::to_writer(&mut *bytes, &value).map_err(|e| e.to_string())?;
    }
    bytes.push(b'}');
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Conversation, LoadKind};
    use serde_json::json;

    #[test]
    fn retiring_one_writer_preserves_the_file_and_other_writers() {
        let dir = std::env::temp_dir().join(format!("clarp-rotate-{}", uuid::Uuid::new_v4()));
        let cache = TranscriptCache::new(&dir);
        let key = "clarp-server:alpha";
        let old = cache.writer(key);
        let other = cache.writer(key);
        let saved = json!({"agents": [{"session": "saved"}]});
        let current = json!({"agents": [{"session": "current"}]});
        let mut commits = 0;
        old.save_roster_with_commit(saved.as_object().unwrap(), || commits += 1).unwrap();
        assert_eq!(commits, 1);
        assert!(old.save_roster_with_commit(&Object::new(), || commits += 1).is_err());
        old.retire();
        old.save_roster_with_commit(current.as_object().unwrap(), || commits += 1).unwrap();
        assert_eq!(commits, 1);
        assert_eq!(cache.load_roster(key), *saved.as_object().unwrap());
        other.save_roster(current.as_object().unwrap()).unwrap();
        old.save_roster(saved.as_object().unwrap()).unwrap();
        assert_eq!(cache.load_roster(key), *current.as_object().unwrap());
        cache.forget_host(key);
        assert!(other.is_retired());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn staging_is_private_and_never_opens_an_existing_name() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = std::env::temp_dir().join(format!("clarp-private-{}", uuid::Uuid::new_v4()));
        let cache = TranscriptCache::new(&dir);
        let writer = cache.writer("alpha");
        let path = cache.path_for("alpha", "chat");
        writer.write_with(&path, b"first", |from, to| {
            assert_eq!(std::fs::metadata(from)?.permissions().mode() & 0o777, 0o600);
            std::fs::rename(from, to)
        }).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let temporary = &writer.staging.temporary;
        symlink(&path, temporary).unwrap();
        assert!(writer.write_atomic(&path, b"second").is_err());
        assert_eq!(std::fs::read_link(temporary).unwrap(), path);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn forget_revokes_a_staged_rename_without_losing_the_replacement() {
        let dir = std::env::temp_dir().join(format!("clarp-staged-{}", uuid::Uuid::new_v4()));
        let cache = TranscriptCache::new(&dir);
        let key = "clarp-server:alpha";
        let old = cache.writer(key);
        let chat = |text: &str| json!({"turns": [{"text": text}]}).as_object().unwrap().clone();
        let stale = json!({"agents": [{"session": "old"}]});
        let fresh = json!({"agents": [{"session": "fresh"}]});
        cache.save(key, "chat", &chat("old")).unwrap();
        old.save_roster(stale.as_object().unwrap()).unwrap();
        let path = cache.path_for(key, "chat");
        let bytes = std::fs::read(&path).unwrap();
        // Stop after the last retirement check, with the staging lock held.
        old.write_with(&path, &bytes, |from, to| {
            assert!(from.exists());
            cache.forget_host(key);
            assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
            cache.save(key, "chat", &chat("fresh")).unwrap();
            cache.save_roster(key, fresh.as_object().unwrap()).unwrap();
            std::fs::rename(from, to)
        }).unwrap();
        old.save_roster(stale.as_object().unwrap()).unwrap();
        let reopened = TranscriptCache::new(&dir);
        assert_eq!(reopened.load(key, "chat"), chat("fresh"));
        assert_eq!(reopened.load_roster(key), *fresh.as_object().unwrap());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_late_roster_save_cannot_claim_a_newer_or_withheld_file() {
        let dir = std::env::temp_dir().join(format!("clarp-reserve-{}", uuid::Uuid::new_v4()));
        let cache = TranscriptCache::new(&dir);
        let key = "host";
        let writer = Arc::new(cache.writer(key));
        let old = json!({"agents": [{"session": "old"}]}).as_object().unwrap().clone();
        let new = json!({"agents": [{"session": "new"}]}).as_object().unwrap().clone();
        let late = writer.clone().prepare_roster_save(old.clone(), || panic!("superseded owner"));
        writer.save_roster(&new).unwrap();
        late().unwrap();
        assert_eq!(cache.load_roster(key), new);
        let hidden = writer.prepare_roster_save(old, || panic!("removed owner"));
        cache.remove_roster(key);
        hidden().unwrap();
        assert!(cache.load_roster(key).is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_cache_data_matches_cache_snapshot_structurally() {
        let mut conversation = Conversation::new();
        conversation.open_session("rachel");
        let log = json!({
            "conversation_id": "c-1",
            "latest_revision": 7,
            "has_more": true,
            "coordination": {"hidden": true, "source": "host", "visibility": "hide"},
            "hidden_after": {"count": 2},
            "turns": [
                {
                    "id": "m-1",
                    "role": "user",
                    "text": "hello \"world\"",
                    "timestamp": "2026-11-25T10:02:03.000Z",
                    "revision": 3,
                    "view": "conversation"
                },
                {
                    "id": "m-2",
                    "role": "assistant",
                    "text": "hi there",
                    "timestamp": "2026-11-25T10:02:04.000Z",
                    "revision": 7,
                    "view": "conversation",
                    "session_rows": 2,
                    "tools": [{"id": "t1", "name": "Read"}],
                    "display_cells": [{"id": "c1", "kind": "subagents"}],
                    "hidden_before": {"count": 1}
                }
            ]
        });
        conversation.apply_log(log.as_object().unwrap(), LoadKind::Tail);
        let dir = std::env::temp_dir().join(format!("clarp-tc-parity-{}", std::process::id()));
        let cache = TranscriptCache::new(&dir);
        let expected = conversation.cache_snapshot();
        cache.save_cache_data("http://127.0.0.1:7682", "rachel", &conversation.cache_data()).unwrap();
        let loaded = cache.load("http://127.0.0.1:7682", "rachel");
        assert_eq!(loaded, expected);
        let save = cache.clone().prepare_chat_save("http://127.0.0.1:7682".into(), "rachel".into(), conversation.cache_data());
        cache.remove("http://127.0.0.1:7682", "rachel");
        save().unwrap();
        assert!(cache.load("http://127.0.0.1:7682", "rachel").is_empty(), "retired write restored deleted words");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

