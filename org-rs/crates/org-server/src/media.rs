//! The files that artifacts show. An upload is the bytes themselves; the answer names them.
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{stream, StreamExt};
use org_core::auth::Session;
use org_core::media::{Received, MAX_MEDIA_BYTES};
use org_core::{artifacts, now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tokio::io::AsyncReadExt;

const READ_BYTES: usize = 256 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/media", post(upload))
        .route("/v1/media/{id}", get(download))
}

pub(crate) struct Media {
    pub id: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub content_type: String,
}

pub(crate) fn not_found() -> ApiError {
    ApiError::not_found("media_not_found", "media not found")
}

pub(crate) fn load(conn: &Connection, id: &str) -> Result<Option<Media>, ApiError> {
    let found = conn
        .prepare_cached(
            "SELECT id, sha256, size_bytes, content_type FROM media_blobs WHERE id = ?1",
        )?
        .query_row([id], |row| {
            Ok(Media {
                id: row.get(0)?,
                sha256: row.get(1)?,
                size_bytes: row.get(2)?,
                content_type: row.get(3)?,
            })
        })
        .optional()?;
    Ok(found)
}

/// The file, if the caller may read it: they sent it, or they may read an artifact that shows it.
/// What no artifact shows is open to every member who was given its ID. Nobody is told that there
/// is a file they may not read.
pub(crate) fn readable(
    conn: &Connection,
    principal: &Principal,
    id: &str,
) -> Result<Option<Media>, ApiError> {
    let sent = conn
        .prepare_cached("SELECT 1 FROM media_uploads WHERE media_id = ?1 AND user_id = ?2")?
        .exists([id, &principal.user_id])?;
    if sent {
        return load(conn, id);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT a.id, a.scope, a.owner_user_id
         FROM artifact_media m JOIN artifacts a ON a.id = m.artifact_id WHERE m.media_id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    let mut shown = false;
    while let Some(row) = rows.next()? {
        let (artifact, scope, owner): (String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        if artifacts::may_read(conn, principal, &artifact, &scope, &owner)? {
            return load(conn, id);
        }
        shown = true;
    }
    if shown || principal.is_external_guest() {
        return Ok(None);
    }
    load(conn, id)
}

/// The IDs of files that a text names, wherever in it they are.
pub(crate) fn named_in(text: &str) -> BTreeSet<&str> {
    const PREFIX: &str = "med_";
    const LENGTH: usize = PREFIX.len() + 32;
    text.match_indices(PREFIX)
        .filter_map(|(at, _)| text.get(at..at + LENGTH))
        .filter(|id| id[PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

fn authorize_upload(principal: &Principal) -> Result<(), ApiError> {
    if principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot upload media",
        ));
    }
    Ok(())
}

/// What the bytes are sent as, and served as from then on.
fn content_type(headers: &HeaderMap) -> Result<String, ApiError> {
    let Some(value) = headers.get(CONTENT_TYPE) else {
        return Ok("application/octet-stream".to_string());
    };
    let value = value.to_str().unwrap_or_default().trim();
    let essence = value.split(';').next().unwrap_or_default().trim();
    let is_token = |part: &str| {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b);
        !part.is_empty() && part.bytes().all(allowed)
    };
    let (kind, subtype) = essence.split_once('/').unwrap_or_default();
    if !is_token(kind) || !is_token(subtype) {
        return Err(ApiError::bad_request(
            "invalid_content_type",
            "Content-Type must be a media type such as image/png",
        ));
    }
    // What a form wraps around a file would be kept as part of it.
    if kind.eq_ignore_ascii_case("multipart")
        || essence.eq_ignore_ascii_case("application/x-www-form-urlencoded")
    {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "raw_bytes_required",
            "send the bytes of the file as the body, not a form",
        ));
    }
    Ok(value.to_string())
}

fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "media_too_large",
        format!("a file has at most {MAX_MEDIA_BYTES} bytes"),
    )
}

/// The ID of these bytes as a file of this type. The same bytes sent before have one already.
pub(crate) fn name(
    conn: &Connection,
    received: &Received,
    content_type: &str,
) -> Result<String, ApiError> {
    let new_id = format!("med_{}", uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO media_blobs (id, sha256, size_bytes, content_type, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(sha256, content_type) DO NOTHING",
        params![
            new_id,
            received.sha256,
            received.size_bytes,
            content_type,
            now_ms()
        ],
    )?;
    let id = conn.query_row(
        "SELECT id FROM media_blobs WHERE sha256 = ?1 AND content_type = ?2",
        [&received.sha256, content_type],
        |row| row.get(0),
    )?;
    Ok(id)
}

async fn upload(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    // Nothing is taken in from somebody who may not send it, nor what is too large by its own
    // account.
    session.read(&state.db, |_, principal| authorize_upload(&principal))?;
    let content_type = content_type(&headers)?;
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_MEDIA_BYTES) {
        return Err(too_large());
    }

    let mut upload = state.media.receive()?;
    let mut body = body.into_data_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError::bad_request("incomplete_upload", "the body ended before it was complete")
        })?;
        if upload.size_bytes + chunk.len() as u64 > MAX_MEDIA_BYTES {
            return Err(too_large());
        }
        upload.write(&chunk).await?;
    }
    if upload.size_bytes == 0 {
        return Err(ApiError::bad_request("empty_media", "the body is empty"));
    }
    let received = upload.finish().await?;

    let media = session.write(&state.db, |conn, principal| {
        authorize_upload(&principal)?;
        let id = name(conn, &received, &content_type)?;
        conn.execute(
            "INSERT OR IGNORE INTO media_uploads (media_id, user_id) VALUES (?1, ?2)",
            [&id, &principal.user_id],
        )?;
        let media = Media {
            id,
            sha256: received.sha256.clone(),
            size_bytes: received.size_bytes,
            content_type,
        };
        record_audit(
            conn,
            Some(&principal.user_id),
            "media.upload",
            &media.id,
            "success",
            &json!({
                "sha256": media.sha256,
                "size_bytes": media.size_bytes,
                "content_type": media.content_type,
            }),
        )?;
        // Before the commit, so that there is never a name without its file.
        state.media.keep(received)?;
        Ok(media)
    })?;

    // The same answer whether the bytes were there already or not: that somebody else sent them
    // is not for the caller to know.
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "media_id": media.id,
            "sha256": media.sha256,
            "size_bytes": media.size_bytes,
            "content_type": media.content_type,
        })),
    ))
}

/// Removes the row of a file that nobody refers to any more: no artifact, no sender and no member
/// whose picture it is. The answer is the hash of the bytes that may go, for [`discard`].
pub(crate) fn forget(conn: &Connection, id: &str) -> Result<Option<String>, ApiError> {
    let forgotten = conn
        .prepare_cached(
            "DELETE FROM media_blobs WHERE id = ?1
             AND NOT EXISTS (SELECT 1 FROM media_uploads WHERE media_id = ?1)
             AND NOT EXISTS (SELECT 1 FROM artifact_media WHERE media_id = ?1)
             AND NOT EXISTS (SELECT 1 FROM users WHERE avatar_media_id = ?1)
             RETURNING sha256",
        )?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(forgotten)
}

/// Takes bytes off the disk once it is final that their row is gone. Were it one step with the
/// row, a commit that fails would leave a name without its file.
pub(crate) fn discard(state: &AppState, sha256: Option<String>) -> Result<(), ApiError> {
    let Some(sha256) = sha256 else {
        return Ok(());
    };
    state.db.write(|conn| {
        // Somebody may have sent the same bytes since.
        let named = conn
            .prepare_cached("SELECT 1 FROM media_blobs WHERE sha256 = ?1")?
            .exists([&sha256])?;
        if !named {
            state.media.remove(&sha256)?;
        }
        Ok(())
    })
}

async fn download(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let media = session
        .read(&state.db, |conn, principal| readable(conn, &principal, &id))?
        .ok_or_else(not_found)?;
    serve(&state, media, &headers, "private, immutable").await
}

/// The bytes of a file, unless the client has them already.
pub(crate) async fn serve(
    state: &AppState,
    media: Media,
    headers: &HeaderMap,
    cache: &'static str,
) -> Result<Response, ApiError> {
    let etag = format!("\"{}\"", media.sha256);
    let kept = [(ETAG, etag.clone()), (CACHE_CONTROL, cache.to_string())];
    let known = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    if known.is_some_and(|known| crate::policy::etag_matches(known, &etag)) {
        return Ok((StatusCode::NOT_MODIFIED, kept).into_response());
    }

    let file = state
        .media
        .read(&media.sha256, media.size_bytes)
        .await
        .map_err(|err| ApiError::internal(format!("cannot read media {}: {err}", media.id)))?;
    let bytes = stream::try_unfold(file, |mut file| async move {
        let mut chunk = Vec::with_capacity(READ_BYTES);
        file.read_buf(&mut chunk).await?;
        let more = (!chunk.is_empty()).then(|| (Bytes::from(chunk), file));
        Ok::<_, std::io::Error>(more)
    });
    let described = [
        (CONTENT_TYPE, media.content_type),
        (CONTENT_LENGTH, media.size_bytes.to_string()),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
    ];
    Ok((kept, described, Body::from_stream(bytes)).into_response())
}
