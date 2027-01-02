//! The installer runs the incoming binary separately from the writer. Exercise the same
//! boundary here, including an offline restore that gets only the manifest and its files.
use super::*;
use rusqlite::Connection;
use std::path::Path;

fn snapshot(place: &Place, data: &Path, dest: &Path) {
    let run = place
        .host_command()
        .arg("pre-upgrade-backup")
        .arg(data)
        .arg(dest)
        .arg("before")
        .ended();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn restore(place: &Place, from: &Path, into: &Path) {
    let run = place
        .host_command()
        .args(["tool", "pod-admin", "backup", "restore", "--data"])
        .arg(into)
        .arg(from)
        .ended();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn seed(data: &Path) -> PathBuf {
    let dir = data.join("agents/example");
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("log.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         CREATE TABLE entries(n INTEGER PRIMARY KEY, body BLOB);
         INSERT INTO entries VALUES(1,randomblob(65536)),(2,randomblob(65536));
         DELETE FROM entries WHERE n=2;",
        )
        .unwrap();
    db
}

fn numbers(data: &Path) -> String {
    let db = data.join("agents/example/log.db");
    let conn = Connection::open(db).unwrap();
    conn.query_row(
        "SELECT group_concat(n) FROM (SELECT n FROM entries ORDER BY n)",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// Whether the drive of this place shares the blocks of a file with a copy of it.
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "sparc", target_arch = "sparc64"))
))]
fn shares_blocks(place: &Place, file: &Path) -> bool {
    let probe = std::fs::File::create(place.root.join("probe")).unwrap();
    rustix::fs::ioctl_ficlone(probe, std::fs::File::open(file).unwrap()).is_ok()
}

#[cfg(target_os = "macos")]
fn shares_blocks(place: &Place, file: &Path) -> bool {
    use rustix::fs::{CWD, CloneFlags, fclonefileat};
    let file = std::fs::File::open(file).unwrap();
    let probe = place.root.join("probe");
    fclonefileat(file, CWD, probe, CloneFlags::NOOWNERCOPY).is_ok()
}

/// How many free pages a copy has. VACUUM INTO leaves none, and a clone carries them along, so
/// this says which of the two made it.
#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        not(any(target_arch = "sparc", target_arch = "sparc64"))
    )
))]
fn free_pages(copy: &Path) -> i64 {
    let conn = Connection::open(copy.join("agents/example/log.db")).unwrap();
    conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .unwrap()
}

#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        not(any(target_arch = "sparc", target_arch = "sparc64"))
    )
))]
#[test]
fn an_unchanged_log_shares_storage_but_never_the_live_inode() {
    use std::os::unix::fs::MetadataExt;
    let place = Place::new("pre-upgrade-share");
    let data = place.root.join("live");
    let db = seed(&data);
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    std::fs::File::open(&db).unwrap().set_modified(old).unwrap();
    let first = place.root.join("pre-upgrade-1");
    let second = place.root.join("pre-upgrade-2");
    snapshot(&place, &data, &first);
    snapshot(&place, &data, &second);
    let a = first.join("agents/example/log.db");
    let b = second.join("agents/example/log.db");
    let ino = |p: &Path| std::fs::metadata(p).unwrap().ino();
    assert_ne!(ino(&db), ino(&a));
    assert_ne!(ino(&db), ino(&b));
    if shares_blocks(&place, &db) {
        // A clone keeps the page layout, including the deliberately freed pages.
        assert_eq!(
            std::fs::metadata(&a).unwrap().len(),
            std::fs::metadata(&db).unwrap().len()
        );
        assert_ne!(ino(&a), ino(&b));
    } else {
        assert_eq!(ino(&a), ino(&b), "unchanged log copied in full");
    }
    std::fs::remove_dir_all(first).unwrap();
    Connection::open(&db)
        .unwrap()
        .execute_batch("DELETE FROM entries")
        .unwrap();
    restore(&place, &second, &data);
    assert_eq!(numbers(&data), "1");
    assert_ne!(ino(&db), ino(&b));
}

#[test]
fn the_copy_includes_committed_wal_pages_and_excludes_an_unfinished_write() {
    let place = Place::new("pre-upgrade-wal");
    // A live log is cloned only where no part of its path is a link, and a Mac's folder for
    // temporary files lies behind one.
    let data = place.root.canonicalize().unwrap().join("live");
    let db = seed(&data);
    let writer = Connection::open(&db).unwrap();
    writer
        .execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO entries VALUES(2,zeroblob(8192));")
        .unwrap();
    assert!(db.with_file_name("log.db-wal").metadata().unwrap().len() > 0);
    let a = place.root.join("pre-upgrade-1");
    snapshot(&place, &data, &a);
    writer
        .execute_batch(
            "INSERT INTO entries VALUES(3,zeroblob(8192));
         PRAGMA cache_size=4; BEGIN IMMEDIATE; INSERT INTO entries VALUES(4,randomblob(131072));",
        )
        .unwrap();
    let b = place.root.join("pre-upgrade-2");
    snapshot(&place, &data, &b);
    writer.execute_batch("COMMIT").unwrap();
    drop(writer);
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            not(any(target_arch = "sparc", target_arch = "sparc64"))
        )
    ))]
    {
        let clones = shares_blocks(&place, &db);
        #[cfg(target_os = "macos")]
        assert!(clones, "the macOS clone probe failed for the live log");
        if clones {
            for copy in [&a, &b] {
                assert!(free_pages(copy) > 0, "{} is no clone", copy.display());
            }
        }
    }
    assert_eq!(numbers(&data), "1,2,3,4");
    restore(&place, &b, &data);
    assert_eq!(numbers(&data), "1,2,3");
    restore(&place, &a, &data);
    assert_eq!(numbers(&data), "1,2");
    // Write directly so the successful test leaves evidence in the workflow log.
    #[cfg(target_os = "macos")]
    writeln!(
        std::io::stderr().lock(),
        "macOS shared the live log in both snapshots and restored only committed WAL rows"
    )
    .unwrap();
}

/// VACUUM INTO leaves a fault in the list of free pages behind, and a clone carries it along.
#[test]
fn one_log_with_a_fault_in_its_free_pages_does_not_cost_the_copy() {
    let place = Place::new("pre-upgrade-fault");
    let data = place.root.join("live");
    let db = seed(&data);
    let mut bytes = std::fs::read(&db).unwrap();
    let free = u32::from_be_bytes(bytes[36..40].try_into().unwrap());
    assert!(free > 0, "the deleted row left no free pages");
    bytes[36..40].copy_from_slice(&(free + 1).to_be_bytes());
    std::fs::write(&db, bytes).unwrap();
    assert_eq!(numbers(&data), "1", "the log itself reads as before");

    let copy = place.root.join("pre-upgrade-1");
    snapshot(&place, &data, &copy);
    restore(&place, &copy, &data);
    assert_eq!(numbers(&data), "1");
}

/// Older releases must be able to restore a snapshot on read-only storage without
/// creating any files beside it.
#[cfg(unix)]
#[test]
fn a_finished_copy_is_restored_from_where_nothing_can_be_written() {
    use std::os::unix::fs::PermissionsExt as _;
    let place = Place::new("pre-upgrade-read-only");
    let data = place.root.join("live");
    seed(&data);
    let copy = place.root.join("pre-upgrade-1");
    snapshot(&place, &data, &copy);
    let agent = copy.join("agents/example");
    let set = |mode: u32| {
        for dir in [&agent, &copy.join("agents"), &copy] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    set(0o500);
    let into = place.root.join("another");
    restore(&place, &copy, &into);
    set(0o700);
    assert_eq!(numbers(&into), "1");
    let beside: Vec<_> = std::fs::read_dir(&agent)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(beside, ["log.db"]);
}
