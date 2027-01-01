//! Files that take long to send. They come in as many pieces as it takes: what has arrived stays,
//! whatever becomes of the connection that brought it.
use super::{
    authorize_upload, content_type, declared_length, empty, incomplete, keep, load, media_type,
    too_large,
};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use org_core::auth::Session;
use org_core::rooms::{self, Kind};
use org_core::{now_ms, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io;
use std::time::Duration;
use tokio::task::{spawn_blocking, JoinError};

/// An upload that nobody gets on with goes after seven days. A whole one is known for as long:
/// whoever sent it may not have heard yet that it is whole.
const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/media/uploads", post(begin))
        .route("/v1/media/uploads/{id}", get(show).put(add).delete(give_up))
}

/// Looks every hour for uploads that nobody gets on with.
pub async fn run(state: AppState) {
    let mut hour = tokio::time::interval(Duration::from_secs(3600));
    loop {
        hour.tick().await;
        if let Err(err) = clear(&state) {
            eprintln!("could not clear old uploads: {err}");
        }
    }
}

/// The files go before their rows. A row without one begins anew, but nothing would ever lead to a
/// file without its row.
fn clear(state: &AppState) -> Result<(), ApiError> {
    let since = now_ms() - KEPT_MS;
    state.db.write(|conn| {
        let mut old = conn.prepare("SELECT id FROM file_uploads WHERE touched_at < ?1")?;
        let mut rows = old.query([since])?;
        while let Some(row) = rows.next()? {
            state.media.give_up(&row.get::<_, String>(0)?)?;
        }
        conn.execute("DELETE FROM file_uploads WHERE touched_at < ?1", [since])?;
        Ok(())
    })
}

type Answer = Result<(StatusCode, Json<Value>), ApiError>;

/// A file that is on its way, or was.
struct Upload {
    id: String,
    room_id: Option<String>,
    content_type: String,
    size_bytes: u64,
    /// Once it is whole.
    media_id: Option<String>,
}

/// The one that the caller began, by its ID or by the name that they gave it. What a Host began is
/// its own, and not its owner's.
fn find(
    conn: &Connection,
    who: &Principal,
    by: &str,
    value: &str,
) -> Result<Option<Upload>, ApiError> {
    let sql = format!(
        "SELECT id, room_id, content_type, size_bytes, media_id FROM file_uploads
         WHERE {by} = ?1 AND user_id = ?2 AND host_id IS ?3"
    );
    let found = conn
        .prepare_cached(&sql)?
        .query_row(params![value, who.user_id, who.host_id], |row| {
            Ok(Upload {
                id: row.get(0)?,
                room_id: row.get(1)?,
                content_type: row.get(2)?,
                size_bytes: row.get(3)?,
                media_id: row.get(4)?,
            })
        })
        .optional()?;
    Ok(found)
}

fn not_found() -> ApiError {
    ApiError::not_found("upload_not_found", "upload not found")
}

/// The one with this ID, while the caller may send what it is.
fn mine(conn: &Connection, who: &Principal, id: &str) -> Result<Upload, ApiError> {
    let upload = find(conn, who, "id", id)?.ok_or_else(not_found)?;
    authorize_upload(conn, who, upload.room_id.as_deref())?;
    Ok(upload)
}

/// What is said where the disk has no room for the rest of a file.
fn no_room(err: io::Error) -> ApiError {
    let err = ApiError::from(err);
    match err.code.as_str() {
        "disk_low" => ApiError::disk_low(
            "the server of the organization does not have enough room for the rest of this file. What has arrived stays, and it can go on later: ask an administrator",
        ),
        _ => err,
    }
}

/// It is not one that nobody gets on with.
fn touch(conn: &Connection, id: &str) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE file_uploads SET touched_at = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

impl Upload {
    /// Makes sure of the room for what has not arrived. One that waited for too long has lost it.
    fn goes_on(&self, state: &AppState) -> Result<(), ApiError> {
        match self.media_id {
            Some(_) => Ok(()),
            None => {
                let room = state.media.expect(&self.id, self.size_bytes);
                room.map_err(no_room)
            }
        }
    }

    /// How much of it is there, and the file itself once that is all. `None` where the file has
    /// been deleted since, with what showed it.
    fn said(&self, conn: &Connection, state: &AppState) -> Result<Option<Value>, ApiError> {
        let Some(id) = &self.media_id else {
            let received = state.media.arrived(&self.id)?;
            let said = json!({"upload_id": self.id, "received": received});
            return Ok(Some(said));
        };
        let said = load(conn, id)?.map(|file| {
            let mut said = file.said();
            said["upload_id"] = json!(self.id);
            said["received"] = json!(self.size_bytes);
            said
        });
        Ok(said)
    }
}

#[derive(Deserialize)]
struct Begin {
    /// The room that the file is for. Only those who read the room can open it.
    room_id: Option<String>,
    content_type: String,
    bytes: u64,
    /// Whoever asks again with the same one goes on with the same upload.
    client_upload_id: String,
}

async fn begin(State(state): State<AppState>, session: Session, Json(wish): Json<Begin>) -> Answer {
    let (room, name) = (wish.room_id.as_deref(), wish.client_upload_id.as_str());
    session.write(&state.db, |conn, who| {
        authorize_upload(conn, &who, room)?;
        if !(1..=128).contains(&name.len()) || !name.bytes().all(|sign| sign.is_ascii_graphic()) {
            return Err(ApiError::bad_request(
                "invalid_client_upload_id",
                "client_upload_id has 1 to 128 visible characters",
            ));
        }
        let content_type = media_type(&wish.content_type)?;
        if wish.bytes == 0 {
            return Err(empty());
        }
        if wish.bytes > state.max_file_bytes {
            return Err(too_large(state.max_file_bytes));
        }
        if let Some(known) = find(conn, &who, "client_upload_id", name)? {
            let same = known.room_id == wish.room_id
                && known.content_type == content_type
                && known.size_bytes == wish.bytes;
            if !same {
                return Err(ApiError::conflict(
                    "client_upload_id_used",
                    "this client_upload_id was used for another file",
                ));
            }
            if let Some(said) = known.said(conn, &state)? {
                known.goes_on(&state)?;
                touch(conn, &known.id)?;
                return Ok((StatusCode::OK, Json(said)));
            }
            conn.execute("DELETE FROM file_uploads WHERE id = ?1", [&known.id])?;
        }
        let id = format!("upl_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO file_uploads (id, user_id, host_id, client_upload_id, room_id,
                                       content_type, size_bytes, touched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                who.user_id,
                who.host_id,
                name,
                room,
                content_type,
                wish.bytes,
                now_ms()
            ],
        )?;
        state.media.expect(&id, wish.bytes)?;
        let said = json!({"upload_id": id, "received": 0});
        Ok((StatusCode::CREATED, Json(said)))
    })
}

async fn show(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.read(&state.db, |conn, who| {
        let said = mine(conn, &who, &id)?.said(conn, &state)?;
        said.map(Json).ok_or_else(not_found)
    })
}

/// Ends one that the caller began, also where they may send nothing to its room any more. A device
/// that reads no direct messages did not begin what its owner sends to one.
async fn give_up(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.write(&state.db, |conn, who| {
        let upload = find(conn, &who, "id", &id)?.ok_or_else(not_found)?;
        if let (Some(room), None) = (&upload.room_id, &who.host_id) {
            if rooms::kind_of(conn, room)? == Some(Kind::Dm) {
                rooms::room_access(conn, &who, room)?;
            }
        }
        state.media.give_up(&id)?;
        conn.execute("DELETE FROM file_uploads WHERE id = ?1", [&id])?;
        Ok(StatusCode::NO_CONTENT)
    })
}

#[derive(Deserialize)]
struct Place {
    /// The place in the file of the first byte of the body.
    from: u64,
}

fn failed(err: JoinError) -> ApiError {
    ApiError::internal(format!("upload: {err}"))
}

/// Takes in what the body has of the file that is not there yet.
async fn add(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Query(place): Query<Place>,
    headers: HeaderMap,
    body: Body,
) -> Answer {
    let upload = session.write(&state.db, |conn, who| {
        let upload = mine(conn, &who, &id)?;
        upload.goes_on(&state)?;
        touch(conn, &id)?;
        Ok(upload)
    })?;
    // What a form wraps around a piece would become part of the file.
    content_type(&headers)?;
    let too_many = || {
        let said = format!(
            "the file has {} bytes, as it was announced",
            upload.size_bytes
        );
        ApiError::bad_request("too_many_bytes", said)
    };
    let mut at = place.from;
    if at.saturating_add(declared_length(&headers).unwrap_or_default()) > upload.size_bytes {
        return Err(too_many());
    }
    let mut body = body.into_data_stream();
    while upload.media_id.is_none() && state.media.arrived(&id)? >= at {
        let Some(chunk) = body.next().await else {
            break;
        };
        let chunk = chunk.map_err(|_| incomplete())?;
        let end = at + chunk.len() as u64;
        if end > upload.size_bytes {
            return Err(too_many());
        }
        let (media, id) = (state.media.clone(), id.clone());
        spawn_blocking(move || media.add(&id, at, &chunk))
            .await
            .map_err(failed)?
            .map_err(no_room)?;
        at = end;
    }
    if upload.media_id.is_none() && state.media.arrived(&id)? == upload.size_bytes {
        // It goes on to its end, although whoever waits for it may be gone by then.
        return tokio::spawn(finish(state, session, id))
            .await
            .map_err(failed)?;
    }
    // Another connection may have brought all of it by now.
    let Json(said) = show(State(state), session, Path(id)).await?;
    if said.get("media_id").is_some() {
        return Ok((StatusCode::CREATED, Json(said)));
    }
    let received = said["received"].as_u64().unwrap_or_default();
    if received < at {
        let missing = "the bytes before these have not arrived";
        return Err(ApiError::conflict("wrong_offset", missing).with("received", received));
    }
    Ok((StatusCode::OK, Json(said)))
}

/// Makes a file of what has arrived. Two connections may get here, and the first one does it.
async fn finish(state: AppState, session: Session, id: String) -> Answer {
    let (media, name) = (state.media.clone(), id.clone());
    let whole = spawn_blocking(move || media.whole(&name))
        .await
        .map_err(failed)?;
    session.write(&state.db, |conn, who| {
        let mut upload = mine(conn, &who, &id)?;
        if upload.media_id.is_none() {
            let room = upload.room_id.as_deref();
            let file = keep(conn, &state, &who, whole?, &upload.content_type, room)?;
            conn.execute(
                "UPDATE file_uploads SET media_id = ?2 WHERE id = ?1",
                [&id, &file],
            )?;
            upload.media_id = Some(file);
        }
        // Nor is anything wanted that a slow connection has begun to send once more.
        state.media.give_up(&id)?;
        let said = upload.said(conn, &state)?.ok_or_else(not_found)?;
        Ok((StatusCode::CREATED, Json(said)))
    })
}
