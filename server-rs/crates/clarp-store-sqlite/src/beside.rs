//! Writes the WAL of the databases that must answer at once back on a thread of its own.
//!
//! With `synchronous=NORMAL` a commit waits for no disk, except the one that finds the WAL full:
//! SQLite writes the WAL back inside that commit, and flushes the WAL and the database. On a
//! busy disk those flushes take seconds, and they were waited for by an agent's own thread or
//! by the fleet's. Here the commit only leaves word, and this thread writes the WAL back through
//! its own connection, while the writer goes on appending.
//!
//! What is kept does not change: a commit is in the WAL when it returns, as before, and the WAL
//! is flushed when it has grown to the same size as before. A WAL that this thread does not get
//! to in time is written back by its writer at [`BACKSTOP_PAGES`], so it stays bounded.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError, mpsc};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};

use crate::vacuum::WAL_JOURNAL_SIZE_LIMIT_BYTES;

/// How long a WAL may get before its writer writes it back itself (32 MiB).
pub(crate) const BACKSTOP_PAGES: i64 = 8192;

static THREAD: LazyLock<Option<Thread>> = LazyLock::new(Thread::start);

struct Thread {
    asks: mpsc::Sender<PathBuf>,
}

/// What the thread has to do and what it is doing.
#[derive(Default)]
struct Work {
    /// The databases asked for and not begun yet: each is asked for once.
    asked: HashSet<PathBuf>,
    /// The one being written back now.
    writing: Option<PathBuf>,
}

static WORK: LazyLock<Mutex<Work>> = LazyLock::new(Mutex::default);
/// Told each time the thread is done with a database.
static DONE: Condvar = Condvar::new();

impl Thread {
    fn start() -> Option<Self> {
        let (asks, asked) = mpsc::channel::<PathBuf>();
        std::thread::Builder::new()
            .name("checkpoints".into())
            .spawn(move || {
                while let Ok(database) = asked.recv() {
                    {
                        let mut work = work();
                        // Taken off first: a commit that comes while this one is written back
                        // asks again, and none is missed. One that is no longer there was
                        // closed meanwhile.
                        if !work.asked.remove(&database) {
                            continue;
                        }
                        work.writing = Some(database.clone());
                    }
                    // One that fails is asked for again by the next commit.
                    let _ = write_back(&database);
                    work().writing = None;
                    DONE.notify_all();
                }
            })
            .ok()?;
        Some(Self { asks })
    }
}

fn work() -> std::sync::MutexGuard<'static, Work> {
    WORK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The WAL of one database, as its writer sees it.
#[derive(Debug)]
pub(crate) struct Wal {
    database: PathBuf,
    wal: PathBuf,
}

impl Wal {
    /// Leaves the writing back of this connection's WAL to the thread, all but the backstop.
    /// Without the thread the connection keeps writing its WAL back itself.
    pub(crate) fn of(conn: &Connection, database: &Path) -> rusqlite::Result<Self> {
        if THREAD.is_some() {
            conn.execute_batch(&format!("PRAGMA wal_autocheckpoint={BACKSTOP_PAGES};"))?;
        }
        Ok(Self {
            database: database.to_owned(),
            wal: wal_of(database),
        })
    }

    /// Called after a commit: a WAL longer than it is kept is asked to be written back. SQLite
    /// cuts the file back to that length at the first commit after all of it was written back,
    /// so a longer one always holds what is still to be written.
    pub(crate) fn committed(&self) {
        let Some(thread) = THREAD.as_ref() else {
            return;
        };
        if overgrown(&self.wal) && work().asked.insert(self.database.clone()) {
            let _ = thread.asks.send(self.database.clone());
        }
    }

    /// Called before the writer closes: the database is its own again. A closing writer writes
    /// its whole WAL back and empties it, and finds it taken while the thread is at it; and
    /// once it has closed, nothing may touch the files, whose times say when it last wrote.
    /// It waits at most for what it would have written back itself.
    pub(crate) fn closing(&self) {
        let mut work = work();
        work.asked.remove(&self.database);
        while work.writing.as_ref() == Some(&self.database) {
            work = DONE.wait(work).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn wal_of(database: &Path) -> PathBuf {
    let mut name = OsString::from(database);
    name.push("-wal");
    PathBuf::from(name)
}

fn overgrown(wal: &Path) -> bool {
    std::fs::metadata(wal).is_ok_and(|meta| {
        i64::try_from(meta.len()).unwrap_or(i64::MAX) > WAL_JOURNAL_SIZE_LIMIT_BYTES
    })
}

/// Writes back what no reader still needs, and never makes a reader or the writer wait. The
/// database is not created when it is gone, and one whose writer closed it meanwhile (and wrote
/// its WAL back) is not touched: its times say when it was last written.
fn write_back(database: &Path) -> rusqlite::Result<()> {
    if !overgrown(&wal_of(database)) {
        return Ok(());
    }
    let conn = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch(
        "PRAGMA busy_timeout=0; PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=0;",
    )?;
    // The writer may close first: the last to close would write the WAL back again, under a
    // lock that holds up who opens the database.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
