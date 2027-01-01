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

#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "sparc", target_arch = "sparc64"))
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
    let probe = std::fs::File::create(place.root.join("probe")).unwrap();
    if rustix::fs::ioctl_ficlone(&probe, std::fs::File::open(&db).unwrap()).is_ok() {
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
