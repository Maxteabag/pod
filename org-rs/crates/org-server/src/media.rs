//! The files that artifacts show. An upload is the bytes themselves; the answer names them. One that
//! was sent to a room is that room's, and nothing but the room opens it.
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
    IF_RANGE, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{stream, StreamExt};
use org_core::auth::Session;
use org_core::media::Received;
use org_core::rooms::{self, Kind};
use org_core::{artifacts, now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::SeekFrom;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

mod unshown;
mod uploads;

const READ_BYTES: usize = 256 * 1024;
/// Seven days, for what nobody gets on with or shows.
const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Names the room that a file was sent to, and says when that was.
const ROOM_ID: &str = "pod-room-id";
const SENT_MS: &str = "pod-sent-ms";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/media", post(upload))
        .route("/v1/media/{id}", get(download))
        .merge(uploads::router())
}

/// Looks every hour for uploads that nobody gets on with, and every day for files that nothing
/// shows.
pub async fn run(state: AppState) {
    let mut hour = tokio::time::interval(Duration::from_secs(3600));
    let mut hours = 0_u64;
    loop {
        hour.tick().await;
        if let Err(err) = uploads::clear(&state) {
            eprintln!("could not clear old uploads: {err}");
        }
        if hours.is_multiple_of(24) {
            unshown::look(&state).await;
        }
        hours += 1;
    }
}

pub(crate) struct Media {
    pub id: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub content_type: String,
    /// The room that it was sent to, if it was sent to one.
    pub room_id: Option<String>,
    created_at: i64,
    /// Whether an artifact shows it, or did once.
    shown: bool,
}

impl Media {
    /// What whoever sent it is told of it.
    fn said(&self) -> Value {
        let mut said = json!({
            "media_id": self.id,
            "sha256": self.sha256,
            "size_bytes": self.size_bytes,
            "content_type": self.content_type,
        });
        if let Some(room) = &self.room_id {
            said["room_id"] = json!(room);
        }
        said
    }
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
            "SELECT id, sha256, size_bytes, content_type, NULL, created_at, shown
             FROM media_blobs WHERE id = ?1
             UNION ALL
             SELECT id, sha256, size_bytes, content_type, room_id, created_at, 0
             FROM room_media WHERE id = ?1",
        )?
        .query_row([id], |row| {
            Ok(Media {
                id: row.get(0)?,
                sha256: row.get(1)?,
                size_bytes: row.get(2)?,
                content_type: row.get(3)?,
                room_id: row.get(4)?,
                created_at: row.get(5)?,
                shown: row.get(6)?,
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
/// What no artifact ever showed is open to every member who was given its ID. Nobody is told that
/// there is a file they may not read, but for one that belongs to a room.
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
    while let Some(row) = rows.next()? {
        if artifacts::is_readable(conn, principal, &row.get::<_, String>(0)?)? {
            return Ok(Some(media));
        }
    }
    let open = !media.shown && !principal.is_external_guest();
    Ok(open.then_some(media))
}

const PREFIX: &str = "med_";
const ID_LENGTH: usize = PREFIX.len() + 32;

/// Whether this has the form of the ID of a file.
pub(crate) fn is_id(text: &str) -> bool {
    text.len() == ID_LENGTH
        && text
            .strip_prefix(PREFIX)
            .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The IDs of files that a text names, wherever in it they are.
pub(crate) fn named_in(text: &str) -> BTreeSet<&str> {
    text.match_indices(PREFIX)
        .filter_map(|(at, _)| text.get(at..at + ID_LENGTH))
        .filter(|id| is_id(id))
        .collect()
}

fn authorize_upload(
    conn: &Connection,
    principal: &Principal,
    room: Option<&str>,
) -> Result<(), ApiError> {
    if let Some(room) = room {
        let access = rooms::room_access(conn, principal, room)?;
        access.require_write()?;
        if access.kind == Kind::Dm {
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
    match headers.get(CONTENT_TYPE) {
        Some(value) => media_type(value.to_str().unwrap_or_default()),
        None => Ok("application/octet-stream".to_string()),
    }
}

fn media_type(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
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

/// How long the body is, as its sender says.
pub(crate) fn declared_length(headers: &HeaderMap) -> Option<u64> {
    let length = headers.get(CONTENT_LENGTH)?;
    length.to_str().ok()?.parse().ok()
}

pub(crate) fn incomplete() -> ApiError {
    ApiError::bad_request("incomplete_upload", "the body ended before it was complete")
}

fn empty() -> ApiError {
    ApiError::bad_request("empty_media", "a file has at least one byte")
}

fn too_large(most: u64) -> ApiError {
    let message = format!("a file has at most {most} bytes");
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "media_too_large", message).with("max_bytes", most)
}

/// The ID of these bytes as a file of this type. The same bytes sent before have one already, and
/// count as sent now.
pub(crate) fn name(
    conn: &Connection,
    sha256: &str,
    size_bytes: u64,
    content_type: &str,
) -> Result<String, ApiError> {
    let new_id = format!("med_{}", uuid::Uuid::new_v4().simple());
    let id = conn.query_row(
        "INSERT INTO media_blobs (id, sha256, size_bytes, content_type, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(sha256, content_type) DO UPDATE SET created_at = excluded.created_at
         RETURNING id",
        params![new_id, sha256, size_bytes, content_type, now_ms()],
        |row| row.get(0),
    )?;
    Ok(id)
}

/// Notes down that this member sent the file.
fn note_sender(conn: &Connection, id: &str, user_id: &str) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO media_uploads (media_id, user_id, shown) VALUES (?1, ?2, 0)
         ON CONFLICT DO UPDATE SET shown = 0",
        [id, user_id],
    )?;
    Ok(())
}

/// Makes a file of a room one of the organization too, as if the caller had sent it there. Its
/// bytes are on the disk already.
pub(crate) fn send_on(
    conn: &Connection,
    principal: &Principal,
    file: &Media,
) -> Result<String, ApiError> {
    let id = name(conn, &file.sha256, file.size_bytes, &file.content_type)?;
    note_sender(conn, &id, &principal.user_id)?;
    Ok(id)
}

/// Notes down who sent the file, among those of the organization.
fn send(
    conn: &Connection,
    principal: &Principal,
    received: &Received,
    content_type: &str,
) -> Result<String, ApiError> {
    let id = name(conn, &received.sha256, received.size_bytes, content_type)?;
    note_sender(conn, &id, &principal.user_id)?;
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
        "INSERT INTO room_media (id, room_id, user_id, sha256, size_bytes, content_type, created_at,
                                 shown)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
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

/// Makes these bytes one of the files, of the room if they were sent to one. The answer is the ID.
fn keep(
    conn: &Connection,
    state: &AppState,
    principal: &Principal,
    received: Received,
    content_type: &str,
    room: Option<&str>,
) -> Result<String, ApiError> {
    let id = match room {
        Some(room) => send_to_room(conn, principal, &received, content_type, room)?,
        None => send(conn, principal, &received, content_type)?,
    };
    // Before the commit, so that there is never a name without its file.
    state.media.keep(received)?;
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
    let declared = declared_length(&headers);
    let most = state.max_file_bytes;
    if declared.is_some_and(|length| length > most) {
        return Err(too_large(most));
    }

    let mut upload = state.media.receive(declared)?;
    let mut body = body.into_data_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| incomplete())?;
        if upload.size_bytes + chunk.len() as u64 > most {
            return Err(too_large(most));
        }
        upload.write(&chunk).await?;
    }
    if upload.size_bytes == 0 {
        return Err(empty());
    }
    let received = upload.finish().await?;

    session.write(&state.db, |conn, principal| {
        authorize_upload(conn, &principal, room)?;
        let id = keep(conn, &state, &principal, received, &content_type, room)?;
        // The same answer whether the bytes were there already or not: that somebody else sent them
        // is not for the caller to know.
        let said = load(conn, &id)?.ok_or_else(not_found)?.said();
        Ok((StatusCode::CREATED, Json(said)))
    })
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
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let media = session
        .read(&state.db, |conn, principal| readable(conn, &principal, &id))?
        .ok_or_else(not_found)?;
    // A Host has one token for all its agents, and has to know which of them may have the file.
    let sent_ms = media.created_at.to_string();
    let room = media.room_id.clone();
    let room = room.map(|room| [(ROOM_ID, room), (SENT_MS, sent_ms)]);
    let file = serve(&state, media, &method, &headers, "private, immutable").await?;
    Ok((room, file).into_response())
}

/// What a request wants of a file.
enum Part {
    Whole,
    /// From one byte to another, both of them included.
    Bytes(u64, u64),
    /// Something that comes after its end.
    Beyond,
}

/// Players ask for one part after the other. Of any other request for parts, as for several at
/// once, they get the whole file, and so they do when they hold a part of another one.
fn part(headers: &HeaderMap, etag: &str, size: u64) -> Part {
    if headers.get(IF_RANGE).is_some_and(|known| known != etag) {
        return Part::Whole;
    }
    let range = headers.get(RANGE).and_then(|range| range.to_str().ok());
    let Some((unit, range)) = range.and_then(|range| range.split_once('=')) else {
        return Part::Whole;
    };
    let Some((from, to)) = range.trim().split_once('-') else {
        return Part::Whole;
    };
    let is_number = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if !unit.trim().eq_ignore_ascii_case("bytes") || !is_number(from) || !is_number(to) {
        return Part::Whole;
    }
    // One that is too large for a number is after the end too.
    let number = |text: &str| (!text.is_empty()).then(|| text.parse().unwrap_or(u64::MAX));
    let last = size.saturating_sub(1);
    match (number(from), number(to)) {
        (None, None) => Part::Whole,
        (Some(from), Some(to)) if to < from => Part::Whole,
        (Some(from), _) if from > last => Part::Beyond,
        (Some(from), to) => Part::Bytes(from, to.unwrap_or(last).min(last)),
        (None, Some(0)) => Part::Beyond,
        (None, Some(count)) => Part::Bytes(size.saturating_sub(count), last),
    }
}

/// The bytes of a file, or those that the client asks for, unless it has them already.
pub(crate) async fn serve(
    state: &AppState,
    media: Media,
    method: &Method,
    headers: &HeaderMap,
    cache: &'static str,
) -> Result<Response, ApiError> {
    let size = media.size_bytes;
    let etag = format!("\"{}\"", media.sha256);
    let kept = [
        (ETAG, etag.clone()),
        (CACHE_CONTROL, cache.to_string()),
        (ACCEPT_RANGES, "bytes".to_string()),
    ];
    let known = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    if known.is_some_and(|known| crate::policy::etag_matches(known, &etag)) {
        return Ok((StatusCode::NOT_MODIFIED, kept).into_response());
    }
    // Whoever only asks what a file is asks about all of it.
    let wanted = match *method {
        Method::GET => part(headers, &etag, size),
        _ => Part::Whole,
    };
    let (status, from, count) = match wanted {
        Part::Whole => (StatusCode::OK, 0, size),
        Part::Bytes(from, to) => (StatusCode::PARTIAL_CONTENT, from, to - from + 1),
        Part::Beyond => {
            let refusal = ApiError::new(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                format!("the file has {size} bytes"),
            );
            let end = [
                (CONTENT_RANGE, format!("bytes */{size}")),
                (ACCEPT_RANGES, "bytes".to_string()),
            ];
            return Ok((end, refusal).into_response());
        }
    };

    let failed =
        |err: std::io::Error| ApiError::internal(format!("cannot read media {}: {err}", media.id));
    let file = state.media.read(&media.sha256, size).await;
    let mut file = file.map_err(failed)?;
    file.seek(SeekFrom::Start(from)).await.map_err(failed)?;
    let bytes = stream::try_unfold(file.take(count), |mut file| async move {
        let mut chunk = Vec::with_capacity(READ_BYTES);
        file.read_buf(&mut chunk).await?;
        let more = (!chunk.is_empty()).then(|| (Bytes::from(chunk), file));
        Ok::<_, std::io::Error>(more)
    });
    let described = [
        (CONTENT_TYPE, media.content_type),
        (CONTENT_LENGTH, count.to_string()),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
    ];
    let which = (status == StatusCode::PARTIAL_CONTENT).then(|| {
        let to = from + count - 1;
        [(CONTENT_RANGE, format!("bytes {from}-{to}/{size}"))]
    });
    Ok((status, kept, described, which, Body::from_stream(bytes)).into_response())
}
