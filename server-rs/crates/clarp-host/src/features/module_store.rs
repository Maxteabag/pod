//! `modules.db`: the owner's module choices, the janitors' settings and what each janitor run
//! cost.
//!
//! Janitors record a run for nearly every message, from tasks on the async runtime. Nothing
//! there may wait for the disk: with every worker waiting for one file's lock, no request of
//! the whole Host is answered. So the runs are written by one thread of their own, which
//! commits together all that came while it wrote, and the file is in WAL mode, where who reads
//! never waits for who writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use rusqlite::{Connection, params};
use tokio::sync::oneshot;

use crate::edge::App;

const FILE: &str = "modules.db";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS module_choices (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS module_factory (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS janitor_overrides (module TEXT, id TEXT, config TEXT NOT NULL, PRIMARY KEY (module,id));
CREATE TABLE IF NOT EXISTS janitor_defaults (id INTEGER PRIMARY KEY CHECK (id = 1), backend TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS janitor_runs (module TEXT, id TEXT, at_ms INTEGER, outcome TEXT,
  tokens INTEGER, latency_ms INTEGER, reason TEXT);
CREATE TABLE IF NOT EXISTS usage_changes(name TEXT PRIMARY KEY, since_ms INTEGER NOT NULL);
INSERT OR IGNORE INTO usage_changes VALUES ('acp_totals',unixepoch()*1000);
CREATE INDEX IF NOT EXISTS janitor_runs_recent ON janitor_runs(module,id,at_ms);";

/// The writers of this process, one for each data folder it has opened.
static WRITERS: Mutex<Option<HashMap<PathBuf, Arc<Writer>>>> = Mutex::new(None);

/// What one run of a janitor came to.
struct Run {
    module: String,
    id: String,
    at_ms: i64,
    outcome: String,
    tokens: Option<u64>,
    latency_ms: u64,
    reason: Option<String>,
}

enum Ask {
    Record(Run),
    /// Answered once every run recorded before it can be read.
    Settled(oneshot::Sender<()>),
}

struct Writer {
    asks: mpsc::Sender<Ask>,
}

impl Writer {
    /// Opens the file, puts it in WAL mode with its tables, and hands the connection to the
    /// thread that writes the runs. The thread keeps it for as long as the process lives: the
    /// last connection to close would write the whole WAL back and remove it, on whoever read.
    fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = connect(path)?;
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            // A file someone else has open stays as it is, and is switched at a later start.
            let _ = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0));
        }
        conn.execute_batch(SCHEMA)?;
        // A run's cost is worth no flush of its own: a power cut may take back the last few,
        // and never harms the file.
        conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
        let (asks, asked) = mpsc::channel();
        std::thread::Builder::new()
            .name("modules".into())
            .spawn(move || write(conn, &asked))
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        Ok(Self { asks })
    }
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(3))?;
    Ok(conn)
}

fn writer(data: &Path) -> rusqlite::Result<Arc<Writer>> {
    let path = data.join(FILE);
    let mut writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
    let writers = writers.get_or_insert_with(HashMap::new);
    if let Some(writer) = writers.get(&path)
        && path.exists()
    {
        return Ok(writer.clone());
    }
    let writer = Arc::new(Writer::open(&path)?);
    writers.insert(path, writer.clone());
    Ok(writer)
}

/// A connection to the store, its tables there. What the owner sets through it is on the disk
/// once it is committed.
pub(super) fn db(data: &Path) -> rusqlite::Result<Connection> {
    writer(data)?;
    connect(&data.join(FILE))
}

/// Leaves what a janitor's run came to with the thread that writes it. It never waits.
pub(super) fn record(
    app: &App,
    module: &str,
    id: &str,
    outcome: &str,
    tokens: Option<u64>,
    latency_ms: u64,
    reason: Option<&str>,
) {
    let run = Run {
        module: module.into(),
        id: id.into(),
        at_ms: app.clock.now_ms(),
        outcome: outcome.into(),
        tokens,
        latency_ms,
        reason: reason.map(Into::into),
    };
    match writer(&app.config.data_dir) {
        Ok(writer) => {
            if writer.asks.send(Ask::Record(run)).is_err() {
                eprintln!("pod-host: could not record module janitor usage: its thread is gone");
            }
        }
        Err(e) => eprintln!("pod-host: could not record module janitor usage: {e}"),
    }
}

/// Waits, without holding a runtime worker, until every run recorded so far can be read.
pub(super) async fn settled(app: &App) {
    let Ok(writer) = writer(&app.config.data_dir) else {
        return;
    };
    let (answer, answered) = oneshot::channel();
    if writer.asks.send(Ask::Settled(answer)).is_ok() {
        let _ = answered.await;
    }
}

fn write(mut conn: Connection, asked: &mpsc::Receiver<Ask>) {
    while let Ok(first) = asked.recv() {
        let mut runs = Vec::new();
        let mut waiting = Vec::new();
        for ask in std::iter::once(first).chain(asked.try_iter()) {
            match ask {
                Ask::Record(run) => runs.push(run),
                Ask::Settled(answer) => waiting.push(answer),
            }
        }
        if let Err(e) = keep(&mut conn, &runs) {
            eprintln!(
                "pod-host: could not record {} module janitor runs: {e}",
                runs.len()
            );
        }
        for answer in waiting {
            let _ = answer.send(());
        }
    }
}

fn keep(conn: &mut Connection, runs: &[Run]) -> rusqlite::Result<()> {
    if runs.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut insert =
            tx.prepare_cached("INSERT INTO janitor_runs VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
        for run in runs {
            insert.execute(params![
                run.module,
                run.id,
                run.at_ms,
                run.outcome,
                run.tokens,
                run.latency_ms,
                run.reason
            ])?;
        }
    }
    tx.commit()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("clarp-module-store-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(at_ms: i64) -> Run {
        Run {
            module: "intentions".into(),
            id: "capture".into(),
            at_ms,
            outcome: "skipped".into(),
            tokens: Some(0),
            latency_ms: 0,
            reason: None,
        }
    }

    fn settle(writer: &Writer) {
        let (answer, answered) = oneshot::channel();
        writer.asks.send(Ask::Settled(answer)).unwrap();
        answered.blocking_recv().unwrap();
    }

    fn times(db: &Connection) -> Vec<i64> {
        let mut statement = db
            .prepare("SELECT at_ms FROM janitor_runs ORDER BY rowid")
            .unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn runs_recorded_at_once_are_all_kept_and_in_order_for_each_recorder() {
        let scratch = Scratch::new("many");
        let store = writer(&scratch.0).unwrap();
        std::thread::scope(|scope| {
            for thread in 0..8_i64 {
                let store = store.clone();
                scope.spawn(move || {
                    for n in 0..200 {
                        store
                            .asks
                            .send(Ask::Record(run(thread * 1000 + n)))
                            .unwrap();
                    }
                });
            }
        });
        settle(&store);
        let kept = times(&db(&scratch.0).unwrap());
        assert_eq!(kept.len(), 1600);
        for thread in 0..8 {
            let own: Vec<i64> = kept
                .iter()
                .copied()
                .filter(|t| t / 1000 == thread)
                .collect();
            assert_eq!(own, (0..200).map(|n| thread * 1000 + n).collect::<Vec<_>>());
        }
    }

    #[test]
    fn who_records_and_who_reads_never_wait_for_a_writer_that_holds_the_file() {
        let scratch = Scratch::new("held");
        let store = writer(&scratch.0).unwrap();
        let mut holder = db(&scratch.0).unwrap();
        let held = holder
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        held.execute("INSERT INTO module_choices VALUES ('goals', 1)", [])
            .unwrap();
        let began = std::time::Instant::now();
        store.asks.send(Ask::Record(run(1))).unwrap();
        let reader = db(&scratch.0).unwrap();
        let choices: i64 = reader
            .query_row("SELECT count(*) FROM module_choices", [], |row| row.get(0))
            .unwrap();
        assert_eq!(choices, 0, "what is not committed is not read");
        assert!(
            began.elapsed() < std::time::Duration::from_secs(1),
            "waited {:?} for the writer",
            began.elapsed()
        );
        held.commit().unwrap();
        settle(&store);
        assert_eq!(times(&reader), [1]);
    }

    #[test]
    fn a_store_of_an_earlier_host_keeps_what_it_holds() {
        let scratch = Scratch::new("earlier");
        let earlier = Connection::open(scratch.0.join(FILE)).unwrap();
        earlier.execute_batch(SCHEMA).unwrap();
        earlier
            .execute_batch(
                "INSERT INTO module_choices VALUES ('stories', 0);
                 INSERT INTO janitor_runs VALUES ('stories','storyteller',7,'created',3,4,NULL);",
            )
            .unwrap();
        drop(earlier);
        let store = writer(&scratch.0).unwrap();
        store.asks.send(Ask::Record(run(8))).unwrap();
        settle(&store);
        let read = db(&scratch.0).unwrap();
        assert_eq!(times(&read), [7, 8]);
        let marker = |db: &Connection| {
            db.query_row(
                "SELECT since_ms FROM usage_changes WHERE name='acp_totals'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert!(marker(&read) > 0);
        read.execute(
            "UPDATE usage_changes SET since_ms=1234 WHERE name='acp_totals'",
            [],
        )
        .unwrap();
        read.execute_batch(SCHEMA).unwrap();
        assert_eq!(marker(&read), 1234);
        let tokens: u64 = read
            .query_row("SELECT tokens FROM janitor_runs WHERE at_ms=7", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(tokens, 3);
        let enabled: bool = read
            .query_row(
                "SELECT enabled FROM module_choices WHERE id='stories'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!enabled);
    }
}
