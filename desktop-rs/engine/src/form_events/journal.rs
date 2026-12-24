//! One writer per physical outbox. The pump only takes the short policy
//! lock. Loopback writes, recovery and policy imports serialize on disk.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

use clarp_core::form_events::{Batch, EventLog, directory};
use serde_json::Value;

use super::{lock, now_ms};

/// All writers to a journal or the repair index lock a stable object.
/// Windows cannot open a directory as a regular file. Keep the lock
/// file in that directory, independent of all replaceable data files.
pub(super) fn writer_handle(dir: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        File::open(dir)
    }
    #[cfg(not(unix))]
    {
        clarp_core::dirs::private_options()
            .read(true)
            .create(true)
            .truncate(false)
            .open(dir.join(".writer.lock"))
    }
}

/// Keep the one-level journal layout used by desktop diagnostics. The
/// prefix is the same origin hash older peers used for their subdirectory.
pub(super) fn hash(id: &str, version: &Value) -> String {
    directory(Path::new(""), id, version)
        .to_string_lossy()
        .into_owned()
}

// Page opens and recovery use this string as a writer key. Keep it
// identical on every platform, even where Path::join inserts backslashes.
fn peer_key(owner: &str, form: &str) -> String {
    format!("peers/{owner}/{form}")
}

pub(super) fn locations(origin: &str, form: &str) -> [String; 3] {
    let owner = hash(origin, &Value::Null);
    [
        format!("{owner}-{form}"),
        peer_key(&owner, form),
        form.to_owned(),
    ]
}

/// Keep legacy files where they were written. In the rare case both roles
/// left a queue, resume both but use only one for new appends.
pub(super) fn location(root: &Path, origin: &str, form: &str) -> Result<String, String> {
    let [current, peer, primary] = locations(origin, form);
    if root
        .join(&current)
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(current);
    }
    for old in [peer, primary] {
        match EventLog::recorded_origin(&root.join(&old)) {
            Ok(Some(saved)) if saved == origin => return Ok(old),
            Ok(_) => {}
            Err(error) => {
                eprintln!("Engine: leaving an unidentified form journal untouched: {error}")
            }
        }
    }
    Ok(current)
}

// A partial scan can still recover the readable queues. It cannot certify
// that a previous origin has drained.
pub(super) struct Candidates {
    pub keys: Vec<String>,
    pub complete: bool,
}

pub(super) fn candidates(root: &Path, origin: &str) -> Candidates {
    let owner = hash(origin, &Value::Null);
    let prefix = format!("{owner}-");
    let mut keys = Vec::new();
    let mut complete = true;
    for (dir, peer) in [
        (root.to_owned(), false),
        (root.join("peers").join(&owner), true),
    ] {
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                complete = false;
                eprintln!(
                    "Engine: cannot list the form event journals in {}: {error}",
                    dir.display()
                );
                continue;
            }
        };
        for item in listing {
            let Ok(item) = item else {
                complete = false;
                continue;
            };
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            let form = name.strip_prefix(&prefix).unwrap_or(name);
            if form.len() != 32 || !form.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            match EventLog::has_outbox(&item.path()) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    complete = false;
                    eprintln!("Engine: cannot inspect the event outbox: {error}");
                    continue;
                }
            }
            match EventLog::recorded_origin(&item.path()) {
                Ok(Some(recorded)) if recorded == origin => {
                    keys.push(if peer {
                        peer_key(&owner, name)
                    } else {
                        name.to_owned()
                    });
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    complete = false;
                    eprintln!(
                        "Engine: queued form events in {} have no recorded Host",
                        item.path().display()
                    );
                }
                Err(error) => {
                    complete = false;
                    eprintln!("Engine: a form event journal cannot be identified: {error}")
                }
            }
        }
    }
    Candidates { keys, complete }
}

struct Disk {
    _writer: File,
    log: EventLog,
    cached: Option<Option<String>>,
    last_draft: Option<Value>,
}

struct Policy {
    // None = unknown, Some(None) = explicitly disabled.
    key: Option<Option<String>>,
    dirty: bool,
    retry_save: bool,
}

pub(super) struct Journal {
    pub artifact: String,
    pub version: Value,
    origin: String,
    disk: Mutex<Disk>,
    pending: AtomicUsize,
    policy: Mutex<Policy>,
}

impl Journal {
    pub fn open(
        root: &Path,
        origin: &str,
        key: &str,
        form: Option<(&str, &Value)>,
    ) -> Result<Arc<Self>, String> {
        let dir = root.join(key);
        if form.is_some() {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let writer =
            writer_handle(&dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
        writer
            .try_lock()
            .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?;
        if EventLog::recorded_origin(&dir)?
            .as_deref()
            .is_some_and(|saved| saved != origin)
        {
            return Err("Pending events belong to another computer connection.".into());
        }
        let log = match form {
            Some((artifact, version)) => EventLog::open(&dir, artifact, version)?,
            None => EventLog::reopen(&dir)?.ok_or("The event checkpoint is missing.")?,
        };
        if log.origin().is_some_and(|recorded| recorded != origin) {
            return Err("Pending events belong to another computer connection.".into());
        }
        let artifact = log.artifact_id().to_owned();
        let version = log.version().clone();
        if !locations(origin, &hash(&artifact, &version))
            .iter()
            .any(|path| path == key)
        {
            return Err(format!(
                "the event journal in {} belongs to another form",
                dir.display()
            ));
        }
        let cached = log.cached_draft_key(origin);
        Ok(Arc::new(Self {
            artifact,
            version,
            origin: origin.to_owned(),
            pending: AtomicUsize::new(log.pending()),
            policy: Mutex::new(Policy {
                key: cached.clone(),
                dirty: false,
                retry_save: false,
            }),
            disk: Mutex::new(Disk {
                _writer: writer,
                log,
                cached,
                last_draft: None,
            }),
        }))
    }

    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    pub fn log(&self, event: &Value, event_id: &str) -> Result<(), String> {
        let mut disk = lock(&self.disk);
        disk.log.enqueue(event, event_id, &self.origin, now_ms())?;
        self.pending.store(disk.log.pending(), Ordering::Release);
        Ok(())
    }

    pub fn draft(&self, values: &Value) -> Result<usize, String> {
        let mut disk = lock(&self.disk);
        // If the reply won the race but its worker has not yet run, import
        // the previous draft before replacing it (the array may disappear).
        let (key, dirty) = self.take_policy();
        let previous = if dirty {
            self.import_policy(&mut disk, &key)
        } else {
            Ok(0)
        };
        disk.last_draft = Some(values.clone());
        let Some(key) = key else { return previous };
        let result = disk.log.capture_draft(values, &key, &self.origin, now_ms());
        self.pending.store(disk.log.pending(), Ordering::Release);
        Ok(previous? + result?)
    }

    pub fn set_policy(&self, key: Option<String>) -> bool {
        let mut policy = lock(&self.policy);
        if policy.key.as_ref() == Some(&key) && !policy.retry_save {
            return false;
        }
        policy.key = Some(key);
        policy.dirty = true;
        policy.retry_save = false;
        true
    }

    // Called under the writer lock so overtaking workers can only apply
    // the latest policy, once.
    fn take_policy(&self) -> (Option<String>, bool) {
        let mut policy = lock(&self.policy);
        (
            policy.key.clone().flatten(),
            std::mem::take(&mut policy.dirty),
        )
    }

    pub fn apply_policy(&self) -> Result<(), String> {
        let mut disk = lock(&self.disk);
        let (key, dirty) = self.take_policy();
        if dirty {
            self.import_policy(&mut disk, &key)?;
        }
        Ok(())
    }

    fn import_policy(&self, disk: &mut Disk, key: &Option<String>) -> Result<usize, String> {
        if disk.cached.as_ref() != Some(key) {
            match disk.log.save_draft_key(&self.origin, key.as_deref()) {
                Ok(()) => disk.cached = Some(key.clone()),
                Err(error) => {
                    eprintln!("Engine: the form's event policy is not kept offline: {error}");
                    let mut policy = lock(&self.policy);
                    if policy.key.as_ref() == Some(key) {
                        policy.retry_save = true;
                    }
                }
            }
        }
        let (Some(key), Some(values)) = (key, &disk.last_draft) else {
            return Ok(0);
        };
        let result = disk.log.capture_draft(values, key, &self.origin, now_ms());
        self.pending.store(disk.log.pending(), Ordering::Release);
        result
    }

    pub fn batch(&self) -> Result<Option<Batch>, ()> {
        match self.disk.try_lock() {
            Ok(disk) => Ok(disk.log.batch()),
            Err(TryLockError::Poisoned(error)) => Ok(error.into_inner().log.batch()),
            Err(TryLockError::WouldBlock) => Err(()),
        }
    }

    pub fn acknowledge(&self, batch: &Batch, receipt: &Value) -> Result<(), String> {
        let mut disk = lock(&self.disk);
        let result = disk.log.acknowledge(batch, receipt);
        self.pending.store(disk.log.pending(), Ordering::Release);
        result
    }
}
