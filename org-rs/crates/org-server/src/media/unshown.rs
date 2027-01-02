//! Files that were sent, and that nothing shows. After seven days they go, if the operator of the
//! server wants that. Otherwise it only says how many there are.
use super::{discard, named_in, KEPT_MS};
use org_core::{now_ms, ApiError, AppState};
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use std::iter::from_fn;
use std::thread;
use std::time::Duration;
use tokio::task::spawn_blocking;

/// What was sent before `?1`, and no artifact has shown at any of its versions. It is not the
/// picture of a member either, nor what an upload became that is still remembered. Whether a
/// message names it, this does not say.
const UNSHOWN: &str = "shown = 0 AND created_at < ?1
    AND id NOT IN (SELECT avatar_media_id FROM users WHERE avatar_media_id IS NOT NULL)
    AND id NOT IN (SELECT media_id FROM file_uploads WHERE media_id IS NOT NULL)";
/// The files of the organization, and those of its rooms.
const TABLES: [&str; 2] = ["media_blobs", "room_media"];
/// After so much of what was said, or so many files, others get to the database.
const TEXT_AT_A_TIME: usize = 512 * 1024;
const FILES_AT_A_TIME: usize = 500;

/// Looks for them once, and writes down how many there are. Nobody waits for it.
pub(super) async fn look(state: &AppState) {
    let own = state.clone();
    let found = spawn_blocking(move || clear(&own)).await;
    let found = found.unwrap_or_else(|err| Err(ApiError::internal(err.to_string())));
    match found {
        Ok(count) if state.deletes_unshown => {
            println!("deleted {count} files that nothing has shown for seven days");
        }
        Ok(count) => println!("{count} files that nothing has shown for seven days, and they stay"),
        Err(err) => eprintln!("could not look for files that nothing shows: {err}"),
    }
}

/// How many there are, or have been deleted.
fn clear(state: &AppState) -> Result<usize, ApiError> {
    let since = now_ms() - KEPT_MS;
    let mut files = state.db.with_conn(|conn| unshown(conn, since))?;
    let (mut at, mut more) = (0, !files.is_empty());
    while more {
        let db = &state.db;
        more = db.with_conn(|conn| leave_named(conn, &mut at, &mut files))?;
        thread::sleep(Duration::from_millis(1));
    }
    if !state.deletes_unshown {
        return Ok(files.len());
    }
    let mut count = 0;
    while !files.is_empty() {
        let unused = state.db.write(|conn| {
            // All of it is asked once more in the step that deletes them.
            while leave_named(conn, &mut at, &mut files)? {}
            let some = from_fn(|| files.pop_first()).take(FILES_AT_A_TIME);
            delete(conn, since, &some.collect::<Vec<_>>())
        })?;
        count += unused.len();
        for sha256 in unused {
            discard(state, Some(sha256))?;
        }
    }
    Ok(count)
}

fn unshown(conn: &Connection, since: i64) -> Result<BTreeSet<String>, ApiError> {
    let of = |table: &str| format!("SELECT id FROM {table} WHERE {UNSHOWN}");
    let mut stmt = conn.prepare(&TABLES.map(of).join(" UNION ALL "))?;
    let found = stmt.query_map([since], |row| row.get(0))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// Takes those out of these files that a message after `at` names. Says whether there may be more
/// messages than it has read.
fn leave_named(
    conn: &Connection,
    at: &mut i64,
    files: &mut BTreeSet<String>,
) -> Result<bool, ApiError> {
    let mut stmt =
        conn.prepare_cached("SELECT seq, body FROM room_messages WHERE seq > ?1 ORDER BY seq")?;
    let mut messages = stmt.query([*at])?;
    let mut read = 0;
    while let Some(message) = messages.next()? {
        *at = message.get(0)?;
        let body: String = message.get(1)?;
        for id in named_in(&body) {
            files.remove(id);
        }
        // One that says little takes its time too.
        read += 100 + body.len();
        if read > TEXT_AT_A_TIME {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The answer is the hashes of the bytes that may go.
fn delete(conn: &Connection, since: i64, files: &[String]) -> Result<Vec<String>, ApiError> {
    let files = serde_json::to_string(files)?;
    let mut unused = Vec::new();
    for table in TABLES {
        let mut stmt = conn.prepare(&format!(
            "DELETE FROM {table} WHERE id IN (SELECT value FROM json_each(?2)) AND {UNSHOWN}
             RETURNING sha256"
        ))?;
        let hashes = stmt.query_map(params![since, files], |row| row.get(0))?;
        unused.extend(hashes.collect::<Result<Vec<String>, _>>()?);
    }
    Ok(unused)
}
