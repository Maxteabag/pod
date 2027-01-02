//! Reading a log beside its one writer, and one that nobody writes to.

use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use clarp_ports::codec::CodecSet;
use clarp_ports::log::{LogError, Seq};
use rusqlite::{Connection, OpenFlags};

use crate::{LOG_FILE, SCHEMA_VERSION, SQL_MAX_SEQ, SqliteLog, storage, vacuum};

/// The log as it is committed now, whoever goes on writing it.
pub(crate) fn committed(agent_dir: &Path, codecs: CodecSet) -> Result<SqliteLog, LogError> {
    let file = is_there(agent_dir)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&file, flags).map_err(storage)?;
    let log = snapshot(conn, &file, codecs)?;
    let mode: String = log
        .conn()?
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(storage)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(LogError::Storage(format!(
            "{} is in {mode} mode: it is read only through its writer",
            file.display()
        )));
    }
    Ok(log)
}

/// The same of one that nobody writes to. Whoever reads a log in WAL mode makes two files beside
/// it, for a writer to be told by, and leaves them there: where a Host looks through all of its
/// dormant agents, two for each of them. Here nobody has to be told, and so none is made. One that
/// has something beside it that is not in its file yet is read like any other.
pub(crate) fn dormant(agent_dir: &Path, codecs: CodecSet) -> Result<SqliteLog, LogError> {
    let file = is_there(agent_dir)?;
    if !is_whole(&file) {
        return committed(agent_dir, codecs);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(as_it_stays(&file), flags).map_err(storage)?;
    snapshot(conn, &file, codecs)
}

fn is_there(agent_dir: &Path) -> Result<PathBuf, LogError> {
    let file = agent_dir.join(LOG_FILE);
    match file.is_file() {
        true => Ok(file),
        false => Err(LogError::Storage(format!(
            "{} is not there",
            file.display()
        ))),
    }
}

/// Whether all that was committed is in the file itself.
fn is_whole(file: &Path) -> bool {
    ["-wal", "-journal"].iter().all(|ending| {
        let mut beside = file.as_os_str().to_owned();
        beside.push(ending);
        match std::fs::metadata(beside) {
            Ok(found) => found.len() == 0,
            Err(why) => why.kind() == ErrorKind::NotFound,
        }
    })
}

/// Names a file that does not change while it is read.
fn as_it_stays(file: &Path) -> String {
    let mut uri = String::from(match file.is_absolute() {
        true => "file://",
        false => "file:",
    });
    for byte in file.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/.-_~".contains(byte) {
            uri.push(char::from(*byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri + "?immutable=1"
}

/// One read transaction that lasts as long as its connection.
fn snapshot(conn: Connection, file: &Path, codecs: CodecSet) -> Result<SqliteLog, LogError> {
    vacuum::apply_reader_pragmas(&conn, vacuum::LOG_CACHE_SIZE_KIB).map_err(storage)?;
    conn.execute_batch("BEGIN DEFERRED").map_err(storage)?;
    // The first read takes the moment every later read of this connection sees;
    // because this snapshot transaction never advances, `last_seq` stays fixed for its lifetime.
    let last_seq: i64 = conn
        .query_row(SQL_MAX_SEQ, [], |row| row.get(0))
        .map_err(storage)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(storage)?;
    if version != 1 && version != SCHEMA_VERSION {
        return Err(LogError::Storage(format!(
            "{} has schema {version}, this build reads schema {SCHEMA_VERSION}",
            file.display()
        )));
    }
    Ok(SqliteLog {
        conn: Some(conn),
        wal: None,
        codecs,
        file: file.to_path_buf(),
        has_v2_indexes: version >= SCHEMA_VERSION,
        read_only: true,
        cached_last_seq: Some(last_seq as Seq),
    })
}
