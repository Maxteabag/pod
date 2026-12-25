use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use clarp_codec::standard_set;
use clarp_ports::kv::KeyValueEngine;
use clarp_ports::log::{AgentLog, Kinds, LogEngine, NewItem};

use super::*;
use crate::{LOG_FILE, SqliteEngine, SqliteKeyValue};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("clarp-beside-{label}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn log(&self) -> Box<dyn AgentLog> {
        SqliteEngine::new()
            .open(&self.0, standard_set("none").unwrap())
            .unwrap()
    }
    fn wal_bytes(&self) -> u64 {
        std::fs::metadata(wal_of(&self.0.join(LOG_FILE))).map_or(0, |meta| meta.len())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `count` commits of one item of 2 KiB each, whose turns are numbered on from `from`.
fn commit(log: &mut dyn AgentLog, from: u64, count: u64) {
    for turn in from..from + count {
        let body = vec![b'a' + (turn % 26) as u8; 2048];
        log.append(&[NewItem::new(100, turn as i64, body).keyed(format!("m-{turn}"))])
            .unwrap();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "never came: {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_full_wal_is_written_back_beside_its_writer_and_stays_short() {
    let scratch = Scratch::new("short");
    let mut log = scratch.log();
    commit(log.as_mut(), 1, 3000);
    let mut next = 3001;
    until("a WAL of the length it is kept at", || {
        commit(log.as_mut(), next, 1);
        next += 1;
        scratch.wal_bytes() <= WAL_JOURNAL_SIZE_LIMIT_BYTES as u64
    });
    assert_eq!(log.last_seq().unwrap(), next - 1);
    let rows = log.read_after(0, Kinds::only(100), usize::MAX).unwrap();
    assert_eq!(rows.len() as u64, next - 1);
    assert!(rows.iter().zip(1..).all(|(row, seq)| row.seq == seq));
}

#[test]
fn what_was_committed_is_there_after_the_process_dies_at_any_moment_of_the_writing_back() {
    let scratch = Scratch::new("killed");
    let mut log = scratch.log();
    let mut last = 0;
    for round in 0..6 {
        commit(log.as_mut(), last + 1, 700);
        last += 700;
        // The files as a killed process leaves them, the writing back wherever it is.
        let left = Scratch::new("left");
        for name in [LOG_FILE.to_owned(), format!("{LOG_FILE}-wal")] {
            std::fs::copy(scratch.0.join(&name), left.0.join(&name)).unwrap();
        }
        let opened = left.log();
        assert_eq!(opened.last_seq().unwrap(), last, "round {round}");
        let rows = opened.read_after(0, Kinds::only(100), usize::MAX).unwrap();
        assert_eq!(rows.len() as u64, last);
        let conn = Connection::open(left.0.join(LOG_FILE)).unwrap();
        let whole: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(whole, "ok");
    }
}

#[test]
fn a_reader_keeps_its_moment_while_the_wal_is_written_back_and_holds_nobody_up() {
    let scratch = Scratch::new("reader");
    let mut log = scratch.log();
    commit(log.as_mut(), 1, 10);
    let reader = SqliteEngine::new()
        .read_committed(&scratch.0, standard_set("none").unwrap())
        .unwrap();
    commit(log.as_mut(), 11, 2000);
    write_back(&scratch.0.join(LOG_FILE)).unwrap();
    let seen = reader.read_after(0, Kinds::only(100), usize::MAX).unwrap();
    assert_eq!(seen.len(), 10, "the reader's moment moved");
    drop(reader);
    let mut next = 2011;
    until("a short WAL once the reader is gone", || {
        commit(log.as_mut(), next, 1);
        next += 1;
        scratch.wal_bytes() <= WAL_JOURNAL_SIZE_LIMIT_BYTES as u64
    });
    assert_eq!(log.last_seq().unwrap(), next - 1);
}

#[test]
fn a_wal_nobody_writes_back_in_time_is_written_back_by_its_writer() {
    let scratch = Scratch::new("stuck");
    let mut log = scratch.log();
    // Asked for already and never begun, as when the thread waits for the disk.
    work().asked.insert(scratch.0.join(LOG_FILE));
    let mut longest = 0;
    for round in 0..30 {
        commit(log.as_mut(), round * 700 + 1, 700);
        longest = longest.max(scratch.wal_bytes());
    }
    work().asked.remove(&scratch.0.join(LOG_FILE));
    let backstop = BACKSTOP_PAGES as u64 * 4120;
    assert!(longest > 8 * 1024 * 1024, "the WAL never grew: {longest}");
    assert!(
        longest < backstop + 1024 * 1024,
        "the WAL grew to {longest}"
    );
    assert_eq!(log.last_seq().unwrap(), 21_000);
}

#[test]
fn a_database_its_writer_closed_or_that_is_gone_is_left_alone() {
    let scratch = Scratch::new("closed");
    let database = scratch.0.join(LOG_FILE);
    let mut log = scratch.log();
    commit(log.as_mut(), 1, 1500);
    drop(log);
    let stamp = |path: &Path| {
        let meta = std::fs::metadata(path).unwrap();
        (meta.len(), meta.modified().unwrap())
    };
    let before = stamp(&database);
    write_back(&database).unwrap();
    assert_eq!(stamp(&database), before);
    assert_eq!(scratch.wal_bytes(), 0);
    let gone = scratch.0.join("gone.db");
    std::fs::write(wal_of(&gone), vec![0; 3 * 1024 * 1024]).unwrap();
    assert!(write_back(&gone).is_err());
    assert!(!gone.exists());
}

#[test]
fn a_writer_that_closes_while_its_wal_is_written_back_leaves_it_empty_and_the_files_at_rest() {
    let scratch = Scratch::new("closing");
    let database = scratch.0.join(LOG_FILE);
    let mut last = 0;
    for round in 0..40 {
        let mut log = scratch.log();
        // Ends at another place each time, some of them just after the thread was asked.
        let count = 500 + round * 7;
        commit(log.as_mut(), last + 1, count);
        last += count;
        drop(log);
        assert_eq!(
            scratch.wal_bytes(),
            0,
            "round {round}: a WAL was left behind"
        );
        let at_rest = std::fs::metadata(&database).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(15));
        let now = std::fs::metadata(&database).unwrap().modified().unwrap();
        assert_eq!(
            now, at_rest,
            "round {round}: written after its writer closed"
        );
    }
    assert_eq!(scratch.log().last_seq().unwrap(), last);
}

#[test]
fn a_key_value_store_is_written_back_beside_its_writer_too() {
    let scratch = Scratch::new("kv");
    let path = scratch.0.join("fleet.db");
    let mut store = SqliteKeyValue::new().open(&path).unwrap();
    let value = vec![b'v'; 2048];
    let mut n = 0;
    let mut put = |store: &mut dyn clarp_ports::kv::KeyValue| {
        n += 1;
        match n % 3 {
            0 => store.put("t", &format!("k-{n}"), &value).unwrap(),
            1 => {
                let write = ("t".to_owned(), format!("k-{n}"), Some(value.clone()));
                store.put_together(&[write]).unwrap();
            }
            _ => drop(store.delete("t", &format!("k-{}", n - 1)).unwrap()),
        }
    };
    for _ in 0..4500 {
        put(store.as_mut());
    }
    until("a short WAL", || {
        put(store.as_mut());
        let wal = std::fs::metadata(wal_of(&path)).map_or(0, |meta| meta.len());
        wal <= WAL_JOURNAL_SIZE_LIMIT_BYTES as u64
    });
    assert!(store.get("t", "k-3").unwrap().is_some());
    assert!(store.get("t", "k-1").unwrap().is_none());
}
