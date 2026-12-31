//! The files that artifacts show. An upload is the bytes themselves; the answer names them. One that
//! was sent to a room is that room's, and nothing but the room opens it.
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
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
use org_core::rooms::{self, Kind};
use org_core::{artifacts, now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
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
    /// The room that it was sent to, if it was sent to one.
    pub room_id: Option<String>,
    created_at: i64,
}

pub(crate) fn not_found() -> ApiError {
    ApiError::not_found("media_not_found", "media not found")
}

fn forbidden() -> ApiError {
    ApiError::forbidden(
        "media_forbidden",
        "this file belongs to a room that you are not in",
    )
}

pub(crate) fn load(conn: &Connection, id: &str) -> Result<Option<Media>, ApiError> {
    let found = conn
        .prepare_cached(
            "SELECT id, sha256, size_bytes, content_type, NULL, created_at FROM media_blobs
             WHERE id = ?1
             UNION ALL
             SELECT id, sha256, size_bytes, content_type, room_id, created_at FROM room_media
             WHERE id = ?1",
        )?
        .query_row([id], |row| {
            Ok(Media {
                id: row.get(0)?,
                sha256: row.get(1)?,
                size_bytes: row.get(2)?,
                content_type: row.get(3)?,
                room_id: row.get(4)?,
                created_at: row.get(5)?,
            })
        })
        .optional()?;
    Ok(found)
}

/// Whether the caller sees what was sent to this room at this time. That they sent it themselves,
/// or that an artifact elsewhere names it, opens nothing.
fn check_room(
    conn: &Connection,
    principal: &Principal,
    room: &str,
    sent_at: i64,
) -> Result<(), ApiError> {
    let access =
        rooms::room_access(conn, principal, room).map_err(|err| match err.code.as_str() {
            "room_forbidden" => forbidden(),
            // On a device of their own they are told what is the matter with it.
            _ => err,
        })?;
    if !access.since.admits(None, sent_at) {
        return Err(forbidden());
    }
    Ok(())
}

/// The file, if the caller may read it: they sent it, or they may read an artifact that shows it.
/// What no artifact shows is open to every member who was given its ID. Nobody is told that there
/// is a file they may not read, but for one that belongs to a room.
pub(crate) fn readable(
    conn: &Connection,
    principal: &Principal,
    id: &str,
) -> Result<Option<Media>, ApiError> {
    let Some(media) = load(conn, id)? else {
        return Ok(None);
    };
    if let Some(room) = &media.room_id {
        check_room(conn, principal, room, media.created_at)?;
        return Ok(Some(media));
    }
    let sent = conn
        .prepare_cached("SELECT 1 FROM media_uploads WHERE media_id = ?1 AND user_id = ?2")?
        .exists([id, &principal.user_id])?;
    if sent {
        return Ok(Some(media));
    }
    let mut stmt =
        conn.prepare_cached("SELECT artifact_id FROM artifact_media WHERE media_id = ?1")?;
    let mut rows = stmt.query([id])?;
    let mut shown = false;
    while let Some(row) = rows.next()? {
        if artifacts::is_readable(conn, principal, &row.get::<_, String>(0)?)? {
            return Ok(Some(media));
        }
        shown = true;
    }
    let open = !shown && !principal.is_external_guest();
    Ok(open.then_some(media))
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

fn authorize_upload(
    conn: &Connection,
    principal: &Principal,
    room: Option<&str>,
) -> Result<(), ApiError> {
    if let Some(room) = room {
        if rooms::room_access(conn, principal, room)?.kind == Kind::Dm {
            rooms::require_open(conn, room, &principal.user_id)?;
        }
    }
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

/// Notes down who sent the file, among those of the organization.
fn send(
    conn: &Connection,
    principal: &Principal,
    received: &Received,
    content_type: &str,
) -> Result<String, ApiError> {
    let id = name(conn, received, content_type)?;
    conn.execute(
        "INSERT OR IGNORE INTO media_uploads (media_id, user_id) VALUES (?1, ?2)",
        [&id, &principal.user_id],
    )?;
    let said = json!({
        "sha256": received.sha256,
        "size_bytes": received.size_bytes,
        "content_type": content_type,
    });
    let who = Some(principal.user_id.as_str());
    record_audit(conn, who, "media.upload", &id, "success", &said)?;
    Ok(id)
}

/// Notes down the file as one of a room. It gets an ID of its own, whatever else has the same bytes,
/// and the log of actions does not say what the bytes are.
fn send_to_room(
    conn: &Connection,
    principal: &Principal,
    received: &Received,
    content_type: &str,
    room: &str,
) -> Result<String, ApiError> {
    let id = format!("med_{}", uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO room_media (id, room_id, user_id, sha256, size_bytes, content_type, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            room,
            principal.user_id,
            received.sha256,
            received.size_bytes,
            content_type,
            now_ms()
        ],
    )?;
    let who = Some(principal.user_id.as_str());
    let said = json!({ "room_id": room });
    record_audit(conn, who, "media.upload", &id, "success", &said)?;
    Ok(id)
}

#[derive(Deserialize)]
struct UploadQuery {
    /// The room that the file is for. Only those who read the room can open it.
    room_id: Option<String>,
}

async fn upload(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let room = query.room_id.as_deref();
    // Nothing is taken in from somebody who may not send it, nor what is too large by its own
    // account.
    session.read(&state.db, |conn, principal| {
        authorize_upload(conn, &principal, room)
    })?;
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

    // The same answer whether the bytes were there already or not: that somebody else sent them
    // is not for the caller to know.
    let mut answer = json!({
        "sha256": received.sha256,
        "size_bytes": received.size_bytes,
        "content_type": content_type,
    });
    let id = session.write(&state.db, |conn, principal| {
        authorize_upload(conn, &principal, room)?;
        let id = match room {
            Some(room) => send_to_room(conn, &principal, &received, &content_type, room)?,
            None => send(conn, &principal, &received, &content_type)?,
        };
        // Before the commit, so that there is never a name without its file.
        state.media.keep(received)?;
        Ok(id)
    })?;
    answer["media_id"] = json!(id);
    if room.is_some() {
        answer["room_id"] = json!(room);
    }
    Ok((StatusCode::CREATED, Json(answer)))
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
        // Somebody may have sent the same bytes since, or have sent them to a room.
        let named = conn
            .prepare_cached(
                "SELECT 1 FROM media_blobs WHERE sha256 = ?1
                 UNION ALL SELECT 1 FROM room_media WHERE sha256 = ?1",
            )?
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
