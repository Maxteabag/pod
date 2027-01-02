//! Which databases an earlier pre-upgrade backup still holds as they are now.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::backup::{BackupDbEntry, load_manifest, sha256_file};

/// What tells a live database apart from itself after any write: SQLite writes a transaction to
/// the database file or its write-ahead log, and either changes that file's time or size. The
/// change time (ctime) is left out, since the Host sets the mode of every database it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceState {
    database: FileState,
    /// Absent when there is no log or it is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wal: Option<FileState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileState {
    device: u64,
    inode: u64,
    bytes: u64,
    modified_s: i64,
    modified_ns: i64,
}

/// A file written this recently may be written again within the same tick of the file system's
/// clock, which would leave its time as it was.
const SETTLED_AFTER_S: i64 = 2;

impl FileState {
    #[cfg(unix)]
    fn of(path: &Path, now_s: i64) -> std::io::Result<Option<Self>> {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Ok(None);
        }
        let state = Self {
            device: meta.dev(),
            inode: meta.ino(),
            bytes: meta.len(),
            modified_s: meta.mtime(),
            modified_ns: meta.mtime_nsec(),
        };
        Ok((state.modified_s.saturating_add(SETTLED_AFTER_S) < now_s).then_some(state))
    }

    #[cfg(not(unix))]
    fn of(_path: &Path, _now_s: i64) -> std::io::Result<Option<Self>> {
        Ok(None)
    }
}

impl SourceState {
    pub(super) fn without_wal(&self) -> bool {
        self.wal.is_none()
    }

    #[cfg(unix)]
    pub(super) fn is_source(&self, meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        self.database.device == meta.dev() && self.database.inode == meta.ino()
    }

    /// The database's state now, or `None` when it cannot be told apart from a later one.
    pub(super) fn of(database: &Path) -> Option<Self> {
        if !super::shared::no_journal(database) {
            return None;
        }
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_secs()).ok())?;
        let mut wal_path = database.as_os_str().to_owned();
        wal_path.push("-wal");
        let wal_path = PathBuf::from(wal_path);
        let wal = match std::fs::symlink_metadata(&wal_path) {
            Ok(meta) if !meta.is_file() => return None,
            Ok(meta) if meta.len() == 0 => None,
            Ok(_) => Some(FileState::of(&wal_path, now_s).ok()??),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(Self {
            database: FileState::of(database, now_s).ok()??,
            wal,
        })
    }
}

/// The newest finished pre-upgrade backup beside `dest`, to copy unchanged databases from.
pub(super) struct PreviousBackup {
    dir: PathBuf,
    databases: HashMap<String, BackupDbEntry>,
}

impl PreviousBackup {
    pub(super) fn beside(dest: &Path) -> Option<Self> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(dest.parent()?)
            .ok()?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("pre-upgrade-")
                    && entry.file_type().is_ok_and(|kind| kind.is_dir())
            })
            .map(|entry| entry.path())
            .collect();
        dirs.sort();
        dirs.into_iter().rev().find_map(|dir| {
            let dir = std::fs::canonicalize(dir).ok()?;
            let manifest = load_manifest(&dir).ok()?;
            let databases = manifest
                .databases
                .into_iter()
                .map(|entry| (entry.relpath.clone(), entry))
                .collect();
            Some(Self { dir, databases })
        })
    }

    /// Copies the earlier snapshot of `rel` to `dst` when the live database is still what that
    /// snapshot read. The copy is hashed against the earlier manifest, so a snapshot damaged
    /// since is never carried on: the database is then read anew.
    pub(super) fn copy_unchanged(
        &self,
        rel: &Path,
        live: &SourceState,
        dst: &Path,
        clones: bool,
    ) -> Option<BackupDbEntry> {
        let entry = self.databases.get(rel.to_str()?)?;
        if entry.source.as_ref() != Some(live) || entry.integrity != "ok" {
            return None;
        }
        let from = self.dir.join(rel);
        if std::fs::canonicalize(&from).ok()? != from
            || !std::fs::symlink_metadata(&from).is_ok_and(|meta| meta.is_file())
        {
            return None;
        }
        let whole = super::shared::reuse(&from, dst, live, clones)
            && sha256_file(dst)
                .is_ok_and(|(bytes, sha256)| bytes == entry.bytes && sha256 == entry.sha256);
        if !whole {
            let _ = std::fs::remove_file(dst);
            return None;
        }
        Some(BackupDbEntry {
            relpath: entry.relpath.clone(),
            bytes: entry.bytes,
            sha256: entry.sha256.clone(),
            integrity: entry.integrity.clone(),
            source: Some(live.clone()),
        })
    }
}
