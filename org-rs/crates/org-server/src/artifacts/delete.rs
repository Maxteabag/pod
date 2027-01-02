//! The end of an artifact. Its owner wants it gone for everybody, and that goes for its earlier
//! versions, its files and every word of it.
use super::Artifact;
use crate::media;
use axum::extract::{Path, State};
use axum::Json;
use org_core::artifacts::sharing::everybody;
use org_core::artifacts::Access;
use org_core::auth::Session;
use org_core::events::{record_artifact_deleted, record_artifact_gone};
use org_core::{now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub(super) async fn delete(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let unused = session.write(&state.db, |conn, who| {
        if Artifact::load(conn, &id)?.is_none() && was_theirs(conn, &id, &who.user_id)? {
            return Ok(None);
        }
        let (artifact, access) = Artifact::readable(conn, &who, &id)?;
        if artifact.is_transcript() {
            return Err(ApiError::forbidden(
                "transcript_fixed",
                "a transcript is deleted with DELETE /v1/calls/{call_id}/transcript",
            ));
        }
        if access != Access::Own {
            return Err(ApiError::forbidden(
                "not_artifact_owner",
                "only its owner deletes an artifact",
            ));
        }
        remove(conn, &state.org_id, &who, &artifact).map(Some)
    })?;
    if let Some(unused) = unused {
        for sha256 in unused {
            media::discard(&state, Some(sha256))?;
        }
        state.db.leave_no_trace()?;
        state.org_events.send_replace(());
    }
    Ok(Json(json!({"ok": true, "artifact_id": id})))
}

/// Whether the caller deleted it before.
fn was_theirs(conn: &Connection, id: &str, user_id: &str) -> Result<bool, ApiError> {
    let theirs = conn
        .prepare_cached(
            "SELECT 1 FROM deleted_artifacts WHERE artifact_id = ?1 AND owner_user_id = ?2",
        )?
        .exists([id, user_id])?;
    Ok(theirs)
}

/// The answer is the hashes of files that nothing needs any more.
fn remove(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    artifact: &Artifact,
) -> Result<Vec<String>, ApiError> {
    let id = &artifact.id;
    let now = now_ms();
    if let Some(room) = artifact.room(conn)? {
        let said = json!({
            "org_id": org_id,
            "room_id": room,
            "artifact_id": id,
            "deleted_by": who.user_id,
            "ts_ms": now,
        });
        record_artifact_deleted(conn, room, &said, artifact.created_at)?;
    } else {
        for reader in everybody(conn, &artifact.placed())?.keys() {
            record_artifact_gone(conn, org_id, id, &who.user_id, reader)?;
        }
    }

    let texts = |sql: &str| -> Result<Vec<String>, ApiError> {
        let mut stmt = conn.prepare_cached(sql)?;
        let found = stmt.query_map([id], |row| row.get(0))?;
        Ok(found.collect::<Result<_, _>>()?)
    };
    let files = texts("SELECT media_id FROM artifact_media WHERE artifact_id = ?1")?;
    // Whoever wrote in it sent these files for it, and that gives them none of them back. Somebody
    // else who sent the same bytes keeps what is theirs, and so does one who sent them once more
    // and has not shown them yet.
    conn.execute(
        "DELETE FROM media_uploads
         WHERE shown = 1
           AND media_id IN (SELECT media_id FROM artifact_media WHERE artifact_id = ?1)
           AND user_id IN (SELECT owner_user_id FROM artifacts WHERE id = ?1
                           UNION SELECT updated_by FROM artifact_revisions WHERE artifact_id = ?1)",
        [id],
    )?;
    let mut unused = texts(
        "DELETE FROM room_media
         WHERE id IN (SELECT media_id FROM artifact_room_media WHERE artifact_id = ?1)
           AND id NOT IN (SELECT media_id FROM artifact_room_media WHERE artifact_id != ?1)
           AND user_id IN (SELECT owner_user_id FROM artifacts WHERE id = ?1
                           UNION SELECT updated_by FROM artifact_revisions WHERE artifact_id = ?1)
         RETURNING sha256",
    )?;
    // Its revisions, whom it was shared with, what was told of it and a front desk's copy go too.
    conn.execute("DELETE FROM artifacts WHERE id = ?1", [id])?;
    for file in &files {
        unused.extend(media::forget(conn, file)?);
    }
    conn.execute(
        "INSERT INTO deleted_artifacts (artifact_id, owner_user_id, deleted_at)
         VALUES (?1, ?2, ?3)",
        params![id, artifact.owner_user_id, now],
    )?;
    let by = Some(who.user_id.as_str());
    let said = json!({"scope": artifact.scope});
    record_audit(
        conn,
        by,
        "artifact.delete",
        id,
        "success",
        &who.noting(said),
    )?;
    Ok(unused)
}
