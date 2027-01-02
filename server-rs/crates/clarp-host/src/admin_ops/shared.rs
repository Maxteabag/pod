//! Block sharing for the installer's standalone pre-upgrade command only. Never
//! run this against the serving process's own SQLite connections: closing a plain
//! file descriptor would release that process's SQLite locks.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, config::DbConfig};

use super::backup::set_private_file_mode;
use super::unchanged::SourceState;

#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "sparc", target_arch = "sparc64"))
))]
fn clone_file(source: &File, dest: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let target = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dest)?;
    if let Err(why) = rustix::fs::ioctl_ficlone(&target, source) {
        std::fs::remove_file(dest)?;
        return Err(why.into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_file(source: &File, dest: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, CloneFlags, fclonefileat};
    fclonefileat(source, CWD, dest, CloneFlags::NOOWNERCOPY)?;
    Ok(())
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        not(any(target_arch = "sparc", target_arch = "sparc64"))
    )
)))]
fn clone_file(_: &File, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn regular(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        let file = File::from(open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    File::open(path)
}

fn finish_clone(dest: &Path) -> Result<(), String> {
    set_private_file_mode(dest)?;
    // Linux syncs the entire staging tree once before publishing the manifest.
    #[cfg(not(target_os = "linux"))]
    File::open(dest)
        .and_then(|file| file.sync_all())
        .map_err(|why| format!("cannot sync {}: {why}", dest.display()))?;
    Ok(())
}

/// Test the destination once. On a filesystem with no clone support we should
/// neither create thousands of doomed targets nor open live databases just to try cloning them.
pub(super) fn available(dest: &Path) -> bool {
    let src = dest.join(".clone-source");
    let dst = dest.join(".clone-target");
    let supported = File::create_new(&src)
        .is_ok_and(|probe| probe.set_len(4096).is_ok() && clone_file(&probe, &dst).is_ok());
    let _ = std::fs::remove_file(src);
    let _ = std::fs::remove_file(dst);
    supported
}

/// Only a finished backup may be hard-linked, never a live file. Never chmod a
/// hard link: that would change the earlier snapshot too.
pub(super) fn reuse(from: &Path, dst: &Path, live: &SourceState, clones: bool) -> bool {
    let Ok(file) = regular(from) else {
        return false;
    };
    if clones && clone_file(&file, dst).is_ok() {
        return finish_clone(dst).is_ok();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let Ok(meta) = file.metadata()
            && meta.mode() & 0o7777 == 0o600
            && !live.is_source(&meta)
            && std::fs::hard_link(from, dst).is_ok()
        {
            return std::fs::symlink_metadata(dst).is_ok_and(|out| {
                out.is_file() && out.dev() == meta.dev() && out.ino() == meta.ino()
            });
        }
    }
    super::backup::copy_file_private(from, dst).is_ok()
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

pub(super) fn no_journal(src: &Path) -> bool {
    let journal = beside(src, "-journal");
    matches!(std::fs::symlink_metadata(journal), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Pin the SQLite snapshot while copying both files. A checkpoint cannot move the main
/// file past our snapshot, and any WAL frames this reader needs cannot be overwritten.
/// Writers can append. Recovery on the clone stops at the last complete commit it sees.
fn capture(src: &Path, file: &File, dst: &Path) -> Option<bool> {
    let wal = beside(src, "-wal");
    // The plain descriptors must outlive the SQLite guard on every exit.
    let log = match regular(&wal) {
        Ok(log) => Some(log),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let guard = Connection::open_with_flags(src, flags).ok()?;
    guard
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .ok()?;
    guard.busy_timeout(std::time::Duration::ZERO).ok()?;
    guard.execute_batch("BEGIN").ok()?;
    // The transaction begins with its first read.
    guard
        .query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
        .ok()?;
    if !same_file(file, src) || !no_journal(src) {
        return None;
    }
    clone_file(file, dst).ok()?;
    match std::fs::symlink_metadata(&wal) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Some(false),
        Ok(meta) if meta.is_file() => {
            let log = log.as_ref()?;
            if !same_file(log, &wal) {
                return None;
            }
            clone_file(log, &beside(dst, "-wal")).ok()?;
            Some(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    matches!((file.metadata(),std::fs::symlink_metadata(path)),(Ok(a),Ok(b))
        if b.is_file() && a.dev()==b.dev() && a.ino()==b.ino())
}

#[cfg(not(unix))]
fn same_file(_: &File, _: &Path) -> bool {
    false
}

/// Leave the copy in rollback mode like VACUUM INTO. Older Hosts can then read it
/// without creating WAL and shared-memory files, even on read-only storage.
fn stand_alone(dst: &Path, wal: bool) -> Option<()> {
    let conn = Connection::open_with_flags(dst, OpenFlags::SQLITE_OPEN_READ_WRITE).ok()?;
    #[cfg(target_os = "linux")]
    conn.execute_batch("PRAGMA synchronous=OFF").ok()?;
    if wal {
        let result: (i64, i64, i64) = conn
            .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .ok()?;
        if result != (0, 0, 0) {
            return None;
        }
    }
    let mode: String = conn
        .query_row("PRAGMA main.journal_mode=DELETE", [], |row| row.get(0))
        .ok()?;
    if mode != "delete" {
        return None;
    }
    conn.close().ok()?;
    if beside(dst, "-wal").try_exists().ok()? {
        return None;
    }
    Some(())
}

/// The common case is an idle database with no WAL. A settled stamp on
/// either side of the atomic clone avoids opening SQLite (and creating its
/// shared-memory file) just to take a lock on every such database.
fn snapshot(src: &Path, dst: &Path, before: Option<&SourceState>) -> Option<()> {
    let file = regular(src).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if file.metadata().ok()?.nlink() != 1 {
            return None;
        }
    }
    let wal = if let Some(stamp) = before.filter(|s| s.without_wal()) {
        clone_file(&file, dst).ok()?;
        if SourceState::of(src).as_ref() != Some(stamp) || !same_file(&file, src) {
            return None;
        }
        false
    } else {
        if !no_journal(src) {
            return None;
        }
        capture(src, &file, dst)?
    };
    stand_alone(dst, wal)?;
    finish_clone(dst).ok()?;
    Some(())
}

/// Recovery and verification still expect exactly one self-contained file.
/// Discard every partial clone before falling back to SQLite's own snapshot.
pub(super) fn try_snapshot(
    src: &Path,
    dst: &Path,
    before: Option<&SourceState>,
) -> Result<bool, String> {
    // A clone can preserve a freelist fault that VACUUM INTO would leave behind.
    // Fall back for this database only, including when the check itself fails.
    if snapshot(src, dst, before).is_some()
        && super::backup::sqlite_integrity_check(dst).is_ok_and(|result| result == "ok")
    {
        return Ok(true);
    }
    if !dst.try_exists().map_err(|why| why.to_string())? {
        return Ok(false);
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let path = beside(dst, suffix);
        if let Err(why) = std::fs::remove_file(&path)
            && why.kind() != io::ErrorKind::NotFound
        {
            return Err(format!("cannot clear {}: {why}", path.display()));
        }
    }
    if let Err(why) = std::fs::remove_file(dst) {
        return Err(format!("cannot discard {}: {why}", dst.display()));
    }
    Ok(false)
}
