use std::path::PathBuf;

use rusqlite::Connection;

use super::apns_doctor_summary;
use super::backup::{
    BackupManifest, MANIFEST_FILE, create_backup, create_backup_with_options, load_manifest,
    pre_upgrade_backup, sha256_file, sqlite_integrity_check, verify_backup,
};
use super::restore::{acquire_host_lock, offline_restore_cli, restore_backup};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clarp-admin-ops-{label}-{}-{}",
        std::process::id(),
        crate::ids::hex(6)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_kv_db(path: &std::path::Path, key: &str, value: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS t (k TEXT PRIMARY KEY, v TEXT);",
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO t (k, v) VALUES (?1, ?2)",
        rusqlite::params![key, value],
    )
    .unwrap();
}

fn read_kv_db(path: &std::path::Path, key: &str) -> String {
    let conn = Connection::open(path).unwrap();
    conn.query_row(
        "SELECT v FROM t WHERE k = ?1",
        rusqlite::params![key],
        |r| r.get(0),
    )
    .unwrap()
}

#[cfg(unix)]
fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn backup_create_and_verify_detects_corruption_and_validates_sqlite() {
    let root = temp_dir("backup");
    let data = root.join("data");
    std::fs::create_dir_all(data.join("agents/a1")).unwrap();

    for rel in ["fleet.db", "agents/a1/log.db"] {
        seed_kv_db(&data.join(rel), "hello", "world");
    }

    let dest = root.join("snap");
    let created = create_backup(&data, &dest, "srv-1", 1_700_000_000_000).unwrap();
    assert_eq!(created["ok"], true);
    assert_eq!(created["databases"], 2);

    #[cfg(unix)]
    {
        assert_eq!(mode_of(&dest), 0o700);
        assert_eq!(mode_of(&dest.join("agents")), 0o700);
        assert_eq!(mode_of(&dest.join("agents/a1")), 0o700);
        assert_eq!(mode_of(&dest.join("fleet.db")), 0o600);
        assert_eq!(mode_of(&dest.join("agents/a1/log.db")), 0o600);
        assert_eq!(mode_of(&dest.join(MANIFEST_FILE)), 0o600);
    }

    let verified = verify_backup(&dest).unwrap();
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(verified["verified"], 2);

    // Refuses overwriting non-empty destination.
    let again = create_backup(&data, &dest, "srv-1", 1_700_000_000_001);
    assert!(again.is_err());

    // Corrupting a backed-up database fails verification.
    let mut bytes = std::fs::read(dest.join("fleet.db")).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(dest.join("fleet.db"), bytes).unwrap();
    let bad = verify_backup(&dest).unwrap();
    assert_eq!(bad["ok"], false, "{bad}");
    assert!(
        bad["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap_or("").contains("sha256 mismatch")),
        "{bad}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn backup_and_restore_full_round_trip_preserves_all_stores_and_files() {
    let root = temp_dir("roundtrip");
    let data = root.join("data");
    let outside = root.join("outside");
    std::fs::create_dir_all(data.join("agents/a1")).unwrap();
    std::fs::create_dir_all(data.join("media/ab")).unwrap();
    std::fs::create_dir_all(data.join("uploads/u1")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let all_dbs = [
        ("fleet.db", "fleet-v1"),
        ("gallery.db", "gallery-v1"),
        ("client-events.sqlite", "events-v1"),
        ("listening.sqlite", "listening-v1"),
        ("playback-receipts.sqlite", "receipts-v1"),
        ("accepted.db", "accepted-v1"),
        ("agents/a1/log.db", "agent-a1-v1"),
    ];
    for (rel, val) in all_dbs {
        seed_kv_db(&data.join(rel), "state", val);
    }

    std::fs::write(data.join("media/ab/photo.bin"), b"original-media-bytes").unwrap();
    std::fs::write(data.join("uploads/u1/doc.txt"), b"original-upload-bytes").unwrap();

    // Symlink pointing outside data_dir must be skipped during backup.
    let outside_secret = outside.join("secret.txt");
    std::fs::write(&outside_secret, b"must-not-be-copied").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_secret, data.join("uploads/u1/escape.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("media/escape_dir")).unwrap();
    }

    let snap = root.join("snap");
    let created = create_backup(&data, &snap, "srv-roundtrip", 1_700_000_000_000).unwrap();
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["databases"], 7, "{created}");
    assert_eq!(created["files"], 2, "{created}");
    assert!(!snap.join("uploads/u1/escape.txt").exists());
    assert!(!snap.join("media/escape_dir").exists());

    let verified = verify_backup(&snap).unwrap();
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(verified["databases_verified"], 7);
    assert_eq!(verified["files_verified"], 2);
    assert_eq!(verified["verified"], 9);

    // Mutate and corrupt live data_dir (including WAL sidecars and extra files/agents).
    for (rel, _) in all_dbs {
        seed_kv_db(&data.join(rel), "state", "MUTATED");
    }
    // Keep a stale WAL file alongside fleet.db and corrupt gallery.db completely.
    std::fs::write(data.join("fleet.db-wal"), b"stale-wal-bytes").unwrap();
    std::fs::write(data.join("fleet.db-shm"), b"stale-shm-bytes").unwrap();
    std::fs::write(data.join("gallery.db"), b"not-a-sqlite-file").unwrap();
    seed_kv_db(&data.join("agents/a2/log.db"), "state", "post-backup-agent");
    std::fs::write(data.join("media/ab/photo.bin"), b"corrupted-media").unwrap();
    std::fs::create_dir_all(data.join("media/zz")).unwrap();
    std::fs::write(data.join("media/zz/extra.bin"), b"extra-file").unwrap();
    std::fs::write(data.join("uploads/u1/doc.txt"), b"mutated-upload").unwrap();

    // Perform verified offline restore.
    let restored = restore_backup(&snap, &data, 1_700_000_010_000).unwrap();
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(restored["restored_databases"], 7);
    assert_eq!(restored["restored_files"], 2);
    assert_eq!(restored["restored_total"], 9);

    let rollback_path = PathBuf::from(restored["rollback_path"].as_str().unwrap());
    assert!(rollback_path.is_dir());
    assert!(rollback_path.join("agents/a2/log.db").is_file());
    assert!(rollback_path.join("media/zz/extra.bin").is_file());
    assert_eq!(
        std::fs::read(rollback_path.join("gallery.db")).unwrap(),
        b"not-a-sqlite-file"
    );

    // Verify exact SQLite row restoration, integrity, sidecar removal, and 0600 perms.
    for (rel, expected_val) in all_dbs {
        let db_path = data.join(rel);
        assert_eq!(sqlite_integrity_check(&db_path).unwrap(), "ok");
        assert_eq!(read_kv_db(&db_path, "state"), expected_val, "db={rel}");
        assert!(
            !data.join(format!("{rel}-wal")).exists(),
            "stale wal for {rel}"
        );
        assert!(
            !data.join(format!("{rel}-shm")).exists(),
            "stale shm for {rel}"
        );
        #[cfg(unix)]
        assert_eq!(mode_of(&db_path), 0o600, "perms for {rel}");
    }
    assert!(!data.join("agents/a2/log.db").exists());
    assert!(!data.join("media/zz/extra.bin").exists());
    assert_eq!(
        std::fs::read(data.join("media/ab/photo.bin")).unwrap(),
        b"original-media-bytes"
    );
    assert_eq!(
        std::fs::read(data.join("uploads/u1/doc.txt")).unwrap(),
        b"original-upload-bytes"
    );
    #[cfg(unix)]
    {
        assert_eq!(mode_of(&data.join("media/ab/photo.bin")), 0o600);
        assert_eq!(mode_of(&data.join("uploads/u1/doc.txt")), 0o600);
        assert_eq!(mode_of(&rollback_path), 0o700);
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restore_rejects_tampered_sha256_and_corrupt_sqlite_before_touching_live_data() {
    let root = temp_dir("tamper");
    let data = root.join("data");
    std::fs::create_dir_all(data.join("uploads/u1")).unwrap();
    seed_kv_db(&data.join("fleet.db"), "k", "v1");
    seed_kv_db(&data.join("accepted.db"), "k", "a1");
    std::fs::write(data.join("uploads/u1/note.txt"), b"hello").unwrap();

    let snap = root.join("snap");
    create_backup(&data, &snap, "srv-tamper", 1_700_000_000_000).unwrap();

    // Update live data so we can prove failed restore never touches it.
    seed_kv_db(&data.join("fleet.db"), "k", "live-current");

    // 1. Tamper companion file bytes without updating manifest -> SHA-256 mismatch.
    std::fs::write(snap.join("uploads/u1/note.txt"), b"TAMPERED").unwrap();
    let err = restore_backup(&snap, &data, 1_700_000_020_000).unwrap_err();
    assert!(
        err.contains("size mismatch") || err.contains("sha256 mismatch"),
        "{err}"
    );
    assert_eq!(read_kv_db(&data.join("fleet.db"), "k"), "live-current");
    assert!(!root.join("pre-restore-1700000020000").exists());

    // Restore companion file, then tamper accepted.db AND forge its manifest SHA-256 -> integrity_check must still reject!
    std::fs::write(snap.join("uploads/u1/note.txt"), b"hello").unwrap();
    std::fs::write(snap.join("accepted.db"), b"corrupt sqlite bytes").unwrap();
    let (new_bytes, new_sha) = sha256_file(&snap.join("accepted.db")).unwrap();
    let mut manifest: BackupManifest =
        serde_json::from_slice(&std::fs::read(snap.join(MANIFEST_FILE)).unwrap()).unwrap();
    for db in &mut manifest.databases {
        if db.relpath == "accepted.db" {
            db.bytes = new_bytes;
            db.sha256 = new_sha.clone();
        }
    }
    std::fs::write(
        snap.join(MANIFEST_FILE),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let err = restore_backup(&snap, &data, 1_700_000_030_000).unwrap_err();
    assert!(
        err.contains("integrity_check") || err.contains("not a database"),
        "{err}"
    );
    assert_eq!(read_kv_db(&data.join("fleet.db"), "k"), "live-current");
    assert!(!root.join("pre-restore-1700000030000").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restore_rejects_path_traversal_and_absolute_paths_in_manifest() {
    let root = temp_dir("traversal");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    seed_kv_db(&data.join("fleet.db"), "k", "live-safe");

    let snap = root.join("snap");
    create_backup(&data, &snap, "srv-trav", 1_700_000_000_000).unwrap();

    for bad_rel in [
        "../escape.db",
        "agents/../../escape.db",
        "/tmp/absolute.db",
        "media\\..\\evil.txt",
    ] {
        let mut manifest: BackupManifest =
            serde_json::from_slice(&std::fs::read(snap.join(MANIFEST_FILE)).unwrap()).unwrap();
        manifest.databases[0].relpath = bad_rel.to_string();
        std::fs::write(
            snap.join(MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let err = restore_backup(&snap, &data, 1_700_000_040_000).unwrap_err();
        assert!(err.contains("unsafe path"), "rel={bad_rel}: {err}");
        assert_eq!(read_kv_db(&data.join("fleet.db"), "k"), "live-safe");
        assert!(!root.join("pre-restore-1700000040000").exists());
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn restore_refuses_while_live_host_lock_is_held_and_cli_succeeds_offline() {
    let root = temp_dir("lock");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    seed_kv_db(&data.join("fleet.db"), "k", "before");

    let snap = root.join("snap");
    create_backup(&data, &snap, "srv-lock", 1_700_000_000_000).unwrap();
    seed_kv_db(&data.join("fleet.db"), "k", "after");

    let lock = acquire_host_lock(&data).unwrap();
    let err = restore_backup(&snap, &data, 1_700_000_050_000).unwrap_err();
    assert!(err.contains("locked by a running Host"), "{err}");
    assert!(err.contains("Stop clarp-host.service"), "{err}");

    let cli_blocked = offline_restore_cli(&[
        "--data".to_string(),
        data.display().to_string(),
        snap.display().to_string(),
    ]);
    assert_eq!(cli_blocked.exit, 1);
    assert!(cli_blocked.stderr.contains("locked by a running Host"));

    // Release Host lock -> offline CLI restore succeeds and prints summary.
    drop(lock);
    let cli_ok = offline_restore_cli(&[
        "--data".to_string(),
        data.display().to_string(),
        snap.display().to_string(),
    ]);
    assert_eq!(cli_ok.exit, 0, "stderr={}", cli_ok.stderr);
    assert!(
        cli_ok.stdout.contains("Restored 1 files"),
        "{}",
        cli_ok.stdout
    );
    assert!(
        cli_ok.stdout.contains("Rollback snapshot"),
        "{}",
        cli_ok.stdout
    );
    assert_eq!(read_kv_db(&data.join("fleet.db"), "k"), "before");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn db_only_pre_upgrade_restore_preserves_backups_and_media_dirs() {
    let root = temp_dir("dbonly");
    let data = root.join("data");
    std::fs::create_dir_all(data.join("media/aa")).unwrap();
    seed_kv_db(&data.join("fleet.db"), "schema", "v1");
    std::fs::write(data.join("media/aa/keep.bin"), b"keep-me").unwrap();

    // Backup lives inside data/backups/ just like real pre-upgrade snapshots.
    let snap = data.join("backups/pre-upgrade-1");
    create_backup_with_options(&data, &snap, "srv-up", 1_700_000_000_000, false).unwrap();

    // Simulate upgrade changing DB and adding another media blob.
    seed_kv_db(&data.join("fleet.db"), "schema", "v2");
    std::fs::write(data.join("media/aa/newer.bin"), b"keep-me-too").unwrap();

    let restored = restore_backup(&snap, &data, 1_700_000_060_000).unwrap();
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(read_kv_db(&data.join("fleet.db"), "schema"), "v1");
    // Backup itself and media directory were NOT clobbered.
    assert!(snap.join(MANIFEST_FILE).is_file());
    assert_eq!(
        std::fs::read(data.join("media/aa/keep.bin")).unwrap(),
        b"keep-me"
    );
    assert_eq!(
        std::fs::read(data.join("media/aa/newer.bin")).unwrap(),
        b"keep-me-too"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// Makes a database look as if it was last written a minute ago.
#[cfg(unix)]
fn settle(path: &std::path::Path) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
}

/// Puts other, equally valid words in a finished snapshot and its manifest, so that a later
/// backup shows whether it copied the snapshot or read the live database.
#[cfg(unix)]
fn mark_snapshot(snap: &std::path::Path, rel: &str, value: &str) {
    seed_kv_db(&snap.join(rel), "hello", value);
    let mut manifest = load_manifest(snap).unwrap();
    let entry = manifest
        .databases
        .iter_mut()
        .find(|entry| entry.relpath == rel)
        .unwrap();
    (entry.bytes, entry.sha256) = sha256_file(&snap.join(rel)).unwrap();
    std::fs::write(
        snap.join(MANIFEST_FILE),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn pre_upgrade_backup_copies_unchanged_databases_and_reads_changed_ones() {
    let root = temp_dir("incremental");
    let (data, backups) = (root.join("data"), root.join("backups"));
    std::fs::create_dir_all(&backups).unwrap();
    let rels = ["fleet.db", "agents/a1/log.db", "agents/a2/log.db"];
    for rel in rels {
        seed_kv_db(&data.join(rel), "hello", "live");
        settle(&data.join(rel));
    }
    let first = backups.join("pre-upgrade-1");
    pre_upgrade_backup(&data, &first, 1, "old").unwrap();
    for rel in rels {
        mark_snapshot(&first, rel, "earlier");
    }

    // Opening a database sets its mode, which changes no content.
    std::fs::set_permissions(
        data.join(rels[1]),
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    seed_kv_db(&data.join(rels[2]), "hello", "written since");
    settle(&data.join(rels[2]));
    // An unfinished backup is not one to copy from.
    std::fs::create_dir_all(backups.join("pre-upgrade-2")).unwrap();

    let second = backups.join(".pre-upgrade-3.tmp");
    pre_upgrade_backup(&data, &second, 2, "old").unwrap();
    assert_eq!(read_kv_db(&second.join(rels[0]), "hello"), "earlier");
    assert_eq!(read_kv_db(&second.join(rels[1]), "hello"), "earlier");
    assert_eq!(read_kv_db(&second.join(rels[2]), "hello"), "written since");
    assert_eq!(mode_of(&second.join(rels[1])), 0o600);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn pre_upgrade_backup_reads_anew_what_it_cannot_vouch_for() {
    let root = temp_dir("incremental-doubt");
    let (data, backups) = (root.join("data"), root.join("backups"));
    std::fs::create_dir_all(&backups).unwrap();
    let (damaged, recent) = ("agents/a1/log.db", "agents/a2/log.db");
    for rel in [damaged, recent] {
        seed_kv_db(&data.join(rel), "hello", "live");
    }
    settle(&data.join(damaged));
    let first = backups.join("pre-upgrade-1");
    pre_upgrade_backup(&data, &first, 1, "old").unwrap();
    // Written within the clock's tick of the snapshot: it says nothing of a later write.
    let manifest = load_manifest(&first).unwrap();
    let source = |rel: &str| {
        let entry = manifest.databases.iter().find(|entry| entry.relpath == rel);
        entry.unwrap().source.clone()
    };
    assert!(source(damaged).is_some());
    assert!(source(recent).is_none());

    let snapshot = first.join(damaged);
    let mut bytes = std::fs::read(&snapshot).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&snapshot, bytes).unwrap();

    let second = backups.join("pre-upgrade-2");
    pre_upgrade_backup(&data, &second, 2, "old").unwrap();
    for rel in [damaged, recent] {
        assert_eq!(read_kv_db(&second.join(rel), "hello"), "live");
    }
    assert_eq!(verify_backup(&second).unwrap()["ok"], true);
    let _ = std::fs::remove_dir_all(&root);
}

/// A running Host keeps its databases open, so what it writes stays in the write-ahead log and
/// the database file itself does not change.
#[cfg(unix)]
#[test]
fn pre_upgrade_backup_reads_anew_what_only_the_write_ahead_log_tells() {
    let root = temp_dir("incremental-wal");
    let (data, backups) = (root.join("data"), root.join("backups"));
    std::fs::create_dir_all(&backups).unwrap();
    let rel = "agents/a1/log.db";
    let (database, log) = (data.join(rel), data.join(format!("{rel}-wal")));
    seed_kv_db(&database, "hello", "before");
    let open = Connection::open(&database).unwrap();
    open.execute_batch("PRAGMA wal_autocheckpoint=0; UPDATE t SET v = 'logged';")
        .unwrap();
    settle(&database);
    settle(&log);
    let file = std::fs::read(&database).unwrap();

    let first = backups.join("pre-upgrade-1");
    pre_upgrade_backup(&data, &first, 1, "old").unwrap();
    assert_eq!(read_kv_db(&first.join(rel), "hello"), "logged");
    mark_snapshot(&first, rel, "earlier");

    // The same log says nothing new; one written to does.
    let second = backups.join("pre-upgrade-2");
    pre_upgrade_backup(&data, &second, 2, "old").unwrap();
    assert_eq!(read_kv_db(&second.join(rel), "hello"), "earlier");
    open.execute_batch("UPDATE t SET v = 'logged since';")
        .unwrap();
    std::fs::File::open(&log)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30))
        .unwrap();
    assert_eq!(std::fs::read(&database).unwrap(), file);
    let third = backups.join("pre-upgrade-3");
    pre_upgrade_backup(&data, &third, 3, "old").unwrap();
    assert_eq!(read_kv_db(&third.join(rel), "hello"), "logged since");
    drop(open);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn apns_doctor_summary_matches_documented_modes() {
    let off = apns_doctor_summary("off", false, "", false, false);
    assert_eq!(off["ok"], true);
    assert!(off["line"].as_str().unwrap().contains("push: off"));

    let direct_missing = apns_doctor_summary("direct", false, "", false, false);
    assert_eq!(direct_missing["ok"], false);

    let relay_bad = apns_doctor_summary("relay", false, "http://plain", false, false);
    assert_eq!(relay_bad["ok"], false);

    let relay_ok = apns_doctor_summary("auto", true, "https://push.example.com", true, true);
    assert_eq!(relay_ok["ok"], true);
    assert!(
        relay_ok["line"]
            .as_str()
            .unwrap()
            .contains("push: through https://push.example.com")
    );
    assert!(relay_ok["line"].as_str().unwrap().contains("fallback"));
}

#[test]
fn plugin_data_and_a_pending_wake_survive_offline_restore() {
    let root = temp_dir("plugins-backup");
    let data = root.join("data");
    let snap = root.join("snapshot");
    seed_kv_db(&data.join("fleet.db"), "contact", "reader");
    let plugin = data.join("plugins.db");
    let entry = r#"{"notebook":"a promise","wakes":{"permit":{"due_ms":2200000000000}}}"#;
    seed_kv_db(&plugin, "test.reader", entry);
    seed_kv_db(&data.join("modules.db"), "setting", "chosen");
    create_backup(&data, &snap, "reader-test", 1700000000000).unwrap();
    seed_kv_db(&plugin, "test.reader", "changed");
    restore_backup(&snap, &data, 1700000010000).unwrap();
    assert_eq!(read_kv_db(&plugin, "test.reader"), entry);
    assert_eq!(read_kv_db(&data.join("modules.db"), "setting"), "chosen");
    std::fs::remove_dir_all(root).unwrap();
}
