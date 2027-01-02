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
    let src = std::fs::File::open(&db).unwrap();
    let probe = place.root.join("probe");
    #[cfg(target_os = "linux")]
    let clones = rustix::fs::ioctl_ficlone(std::fs::File::create(probe).unwrap(), src).is_ok();
    #[cfg(target_os = "macos")]
    let clones = {
        use rustix::fs::{CWD, CloneFlags, fclonefileat};
        fclonefileat(src, CWD, probe, CloneFlags::NOOWNERCOPY).is_ok()
    };
    if clones {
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
    let data = place.root.join("live");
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
    assert_eq!(numbers(&data), "1,2,3,4");
    restore(&place, &b, &data);
    assert_eq!(numbers(&data), "1,2,3");
    restore(&place, &a, &data);
    assert_eq!(numbers(&data), "1,2");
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
