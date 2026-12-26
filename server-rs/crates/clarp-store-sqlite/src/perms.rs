//! Private filesystem permission helpers for SQLite databases and their parent directories.

use std::path::Path;

/// Creates `dir` (and missing parents) and enforces mode `0o700` on Unix.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Ensures `path` exists with mode `0o600` on Unix before SQLite opens it, and tightens
/// permissions on existing database files as well.
///
/// A database that is there is never opened here. SQLite's locks belong to the whole process:
/// closing any descriptor of a file gives back every lock the process holds on it, also those
/// of its other connections, which go on as if they held them.
pub(crate) fn ensure_private_db_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        const PRIVATE: u32 = 0o600;
        match std::fs::metadata(path) {
            Ok(there) if there.permissions().mode() & 0o777 == PRIVATE => return Ok(()),
            Ok(_) => {}
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
                let made = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(PRIVATE)
                    .open(path);
                match made {
                    Ok(_) => {}
                    // Another opener made it since it was looked for: it is there now, and is
                    // not opened here either.
                    Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(why) => return Err(why),
                }
            }
            Err(why) => return Err(why),
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(PRIVATE))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    /// The locks this process holds on the file, as the system has them for each of its open
    /// descriptors. `/proc/locks` lists every lock of the machine and is read piece by piece: a lock
    /// taken elsewhere meanwhile makes a line of it come twice or not at all.
    fn locks_on(path: &Path) -> usize {
        let file = std::fs::metadata(path).unwrap();
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            // A descriptor another test closes meanwhile is gone when it is looked at.
            .filter(|fd| {
                std::fs::metadata(fd.path())
                    .is_ok_and(|open| (open.dev(), open.ino()) == (file.dev(), file.ino()))
            })
            .filter_map(|fd| {
                let info = Path::new("/proc/self/fdinfo").join(fd.file_name());
                std::fs::read_to_string(info).ok()
            })
            .map(|info| info.lines().filter(|l| l.starts_with("lock:")).count())
            .sum()
    }

    #[test]
    fn a_database_opened_again_keeps_the_locks_of_its_other_connections() {
        let dir = std::env::temp_dir().join(format!("clarp-perms-{}", std::process::id()));
        ensure_private_dir(&dir).unwrap();
        let path = dir.join("log.db");
        ensure_private_db_file(&path).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        let conn = rusqlite::Connection::open(&path).unwrap();
        crate::ensure_wal_mode(&conn).unwrap();
        conn.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (1);")
            .unwrap();
        let held = locks_on(&path);
        assert!(held > 0);
        ensure_private_db_file(&path).unwrap();
        assert_eq!(locks_on(&path), held);
        // One left open to others is closed to them, and its locks stay too.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        ensure_private_db_file(&path).unwrap();
        assert_eq!((mode(&path), locks_on(&path)), (0o600, held));
        drop(conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
