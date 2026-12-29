//! A take the user threw away on purpose.
//!
//! What was streamed of it is deleted here too, and it is never offered for recovery. Its row
//! stays, without its title or the details of a call, as the answer to a chunk or a finalize that
//! was already on its way.
use super::sessions::{SessionRow, chunks_dir, load_session};
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{fs, path::Path as FsPath};

/// `recording_sessions.status` of a take that was thrown away.
pub(super) const STATUS: &str = "discarded";

#[derive(Serialize)]
pub(super) struct Discarded {
    ok: bool,
    id: String,
    status: &'static str,
    /// The recording the session was saved as before. It is not deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    recording_id: Option<String>,
}

fn remove_dir(dir: &FsPath) -> Answer<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(disk(e)),
        _ => Ok(()),
    }
}

fn remove_files(data_dir: &FsPath, id: &str) -> Answer<()> {
    remove_dir(&chunks_dir(data_dir, id))?;
    remove_dir(&store::leftover_dir(&data_dir.join("recordings"), id))
}

/// `DELETE /recordings/sessions/{id}`, by the session's id or, for a device that never got the
/// answer to its create, by its `client_id`. An unknown session is already gone.
pub(super) async fn discard(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(key): Path<String>,
) -> Answer<Json<Discarded>> {
    store::access(&app, move |app, db| {
        let known: Option<String> = db
            .query_row(
                "SELECT id FROM recording_sessions
                 WHERE id=?1 OR client_id=?1 ORDER BY id=?1 DESC LIMIT 1",
                [&key],
                |row| row.get(0),
            )
            .optional()?;
        let session = known.map(|id| load_session(db, &id)).transpose()?.flatten();
        let Some(SessionRow {
            id,
            status,
            recording_id,
            kind,
            call,
            ..
        }) = session
        else {
            return Ok(Json(Discarded {
                ok: true,
                id: key,
                status: STATUS,
                recording_id: None,
            }));
        };
        calls::allow(&out, kind, call.as_ref())?;
        if status == "finalized" {
            let recording_id = Some(recording_id.unwrap_or_else(|| id.clone()));
            return Ok(Json(Discarded {
                ok: true,
                id,
                status: "finalized",
                recording_id,
            }));
        }
        // The row first: a stop after it has the files removed at the next start.
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM recording_chunks WHERE session_id=?", [&id])?;
        live_agent::book::forget(&tx, &id)?;
        tx.execute(
            "UPDATE recording_sessions SET status=?, title='', context_json=NULL, updated_at_ms=?
             WHERE id=?",
            params![STATUS, app.clock.now_ms(), id],
        )?;
        tx.commit()?;
        store::forget_turn(app, &id)?;
        remove_files(&app.config.data_dir, &id)?;
        Ok(Json(Discarded {
            ok: true,
            id,
            status: STATUS,
            recording_id: None,
        }))
    })
    .await
}

/// Work on a session that failed may have failed because the take was thrown away meanwhile. Then
/// what it wrote since goes too, and the answer says so whatever the failure looked like.
pub(super) async fn settle<T>(app: &App, id: String, result: Answer<T>) -> Answer<T> {
    let failure = match result {
        Ok(done) => return Ok(done),
        Err(failure) => failure,
    };
    let gone = store::access(app, move |app, db| {
        let gone = load_session(db, &id)?.is_some_and(|session| session.status == STATUS);
        if gone {
            remove_files(&app.config.data_dir, &id)?;
        }
        Ok(gone)
    })
    .await?;
    Err(if gone { discarded() } else { failure })
}

/// Files a stop left behind after their session was thrown away.
pub(super) fn sweep(db: &Connection, data_dir: &FsPath) -> Answer<()> {
    let ids = db
        .prepare("SELECT id FROM recording_sessions WHERE status=?")?
        .query_map([STATUS], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        if let Err(e) = remove_files(data_dir, &id) {
            eprintln!(
                "clarp-host: discarded recording cleanup ({id}): {}",
                e.message()
            );
        }
    }
    Ok(())
}
