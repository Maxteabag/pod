//! What an artifact was at each of its revisions.
use super::sharing::Sharing;
use super::{author, Artifact};
use axum::extract::{Path, Query, State};
use axum::Json;
use org_core::auth::Session;
use org_core::{ApiError, AppState};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

const MOST: i64 = 500;

pub(super) fn not_found() -> ApiError {
    ApiError::not_found("revision_not_found", "the artifact has no such revision")
}

#[derive(Debug, Deserialize)]
pub(super) struct Paging {
    /// Only those before this one.
    before: Option<i64>,
    /// Left out: all of them.
    limit: Option<i64>,
}

/// The latest first.
pub(super) async fn list(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Query(paging): Query<Paging>,
) -> Result<Json<Value>, ApiError> {
    let limit = paging.limit.map(|limit| limit.clamp(1, MOST));
    let revisions = session.read(&state.db, |conn, who| {
        Artifact::readable(conn, &who, &id)?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT revision, version_label, title, summary, sha256, media_id, updated_at,
                    updated_by, {}, updated_by_agent, restored_from
             FROM artifact_revisions r WHERE artifact_id = ?1 AND revision < ?2
             ORDER BY revision DESC LIMIT ?3",
            author("r")
        ))?;
        let before = paging.before.unwrap_or(i64::MAX);
        // One more than asked for says whether there are more. -1: all of them.
        let most = limit.map_or(-1, |limit| limit + 1);
        let revisions = stmt.query_map(params![id, before, most], |row| {
            Ok(json!({
                "revision": row.get::<_, u64>(0)?,
                "version_label": row.get::<_, Option<String>>(1)?,
                "title": row.get::<_, String>(2)?,
                "summary": row.get::<_, String>(3)?,
                "sha256": row.get::<_, String>(4)?,
                "media_id": row.get::<_, Option<String>>(5)?,
                "updated_at": row.get::<_, i64>(6)?,
                "updated_by": row.get::<_, String>(7)?,
                "updated_by_name": row.get::<_, Option<String>>(8)?,
                "updated_by_agent": row.get::<_, Option<String>>(9)?,
                "restored_from": row.get::<_, Option<u64>>(10)?,
            }))
        })?;
        Ok(revisions.collect::<Result<Vec<_>, _>>()?)
    })?;
    let mut revisions = revisions;
    let has_more = limit.is_some_and(|limit| revisions.len() as i64 > limit);
    if has_more {
        revisions.pop();
    }
    Ok(Json(json!({
        "artifact_id": id,
        "revisions": revisions,
        "has_more": has_more,
    })))
}

/// Who it is shared with is told as it is now, for that is not a part of what it was.
pub(super) async fn one(
    State(state): State<AppState>,
    session: Session,
    Path((id, revision)): Path<(String, i64)>,
) -> Result<Json<Value>, ApiError> {
    let whole = session.read(&state.db, |conn, who| {
        let (now, access) = Artifact::readable(conn, &who, &id)?;
        let revision = u64::try_from(revision).map_err(|_| not_found())?;
        let then = now.at(conn, revision)?.ok_or_else(not_found)?;
        let shared = Sharing::of(conn, &who, &then, access)?;
        Ok(then.whole(&state.org_id, &shared))
    })?;
    Ok(Json(whole))
}
