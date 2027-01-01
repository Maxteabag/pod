//! A member's picture. It has a route of its own: the same bytes may also be in an artifact that
//! somebody cannot read, and that closes them there and not here.
use super::{picture, profile};
use crate::media;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::CONTENT_LENGTH;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use axum::routing::{get, put};
use axum::Router;
use futures_util::StreamExt;
use org_core::auth::Session;
use org_core::media::Received;
use org_core::{record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection};
use serde_json::json;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use tokio::sync::oneshot;

type Work = Box<dyn FnOnce() + Send>;

/// Takes the pictures apart, one after the other. One may need a quarter of a gigabyte for that
/// moment, and a small machine has one gigabyte for everything. They all have the same thread, for
/// what a picture gives back may be kept for the thread that had it.
static WORKER: Mutex<Option<Sender<Work>>> = Mutex::new(None);

fn worker() -> io::Result<Sender<Work>> {
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(worker) = &*worker {
        return Ok(worker.clone());
    }
    let (sender, work) = channel::<Work>();
    let all = move || {
        for one in work {
            // Whatever is wrong with one picture, the next one has its turn.
            let _ = catch_unwind(AssertUnwindSafe(one));
        }
    };
    thread::Builder::new().name("pictures".into()).spawn(all)?;
    Ok(worker.insert(sender).clone())
}

/// The picture that the others see, made of this file when it is its turn.
async fn portrait(file: Received) -> Result<Vec<u8>, ApiError> {
    let (answer, answered) = oneshot::channel();
    let work = move || {
        // Nothing is begun for somebody who has gone.
        if !answer.is_closed() {
            let file = file.read().map_err(ApiError::from);
            let _ = answer.send(file.and_then(|file| picture::portrait(&file)));
        }
    };
    let failed = |err: &dyn std::fmt::Display| ApiError::internal(format!("picture: {err}"));
    worker()?.send(Box::new(work)).map_err(|err| failed(&err))?;
    answered.await.map_err(|err| failed(&err))?
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/avatar", put(set).delete(remove))
        .route("/v1/members/{id}/avatar", get(show))
}

/// The file, of which no more is taken in than a picture may have. It is on the disk, for it may
/// have to wait, and many others with it.
async fn received(state: &AppState, headers: &HeaderMap, body: Body) -> Result<Received, ApiError> {
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|length| length > picture::MAX_BYTES as u64) {
        return Err(picture::too_large());
    }
    let mut file = state.media.receive(declared)?;
    let mut body = body.into_data_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError::bad_request("incomplete_upload", "the body ended before it was complete")
        })?;
        if file.size_bytes + chunk.len() as u64 > picture::MAX_BYTES as u64 {
            return Err(picture::too_large());
        }
        file.write(&chunk).await?;
    }
    Ok(file.finish().await?)
}

/// Shows this file, or none, as the picture of the member from now on. The answer is the hash of
/// bytes that nobody needs any more.
fn replace(
    conn: &Connection,
    who: &Principal,
    media_id: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let user_id = &who.user_id;
    let before: Option<String> = conn.query_row(
        "SELECT avatar_media_id FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )?;
    if before.as_deref() == media_id {
        return Ok(None);
    }
    conn.execute(
        "UPDATE users SET avatar_media_id = ?2, profile_revision = profile_revision + 1
         WHERE id = ?1",
        params![user_id, media_id],
    )?;
    record_audit(
        conn,
        Some(user_id),
        "member.avatar_update",
        user_id,
        "success",
        &who.noting(json!({"avatar": media_id.is_some()})),
    )?;
    match before {
        Some(before) => media::forget(conn, &before),
        None => Ok(None),
    }
}

async fn set(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    // Nothing is taken in from somebody who has no picture here. They are asked again when it is
    // all there.
    session.read(&state.db, |_, principal| Session::require_device(principal))?;
    let file = received(&state, &headers, body).await?;
    let jpeg = portrait(file).await?;
    let mut upload = state.media.receive(Some(jpeg.len() as u64))?;
    upload.write(&jpeg).await?;
    let received = upload.finish().await?;
    let (answer, unused) = state.db.write(|conn| {
        let principal = session.human(conn)?;
        let (sha256, size) = (&received.sha256, received.size_bytes);
        let id = media::name(conn, sha256, size, picture::CONTENT_TYPE)?;
        let unused = replace(conn, &principal, Some(&id))?;
        // Before the commit, so that there is never a name without its file.
        state.media.keep(received)?;
        Ok((profile::own(conn, &principal)?, unused))
    })?;
    media::discard(&state, unused)?;
    state.org_events.send_replace(());
    Ok(answer)
}

async fn remove(State(state): State<AppState>, session: Session) -> Result<Response, ApiError> {
    let (answer, unused) = state.db.write(|conn| {
        let principal = session.human(conn)?;
        let unused = replace(conn, &principal, None)?;
        Ok((profile::own(conn, &principal)?, unused))
    })?;
    media::discard(&state, unused)?;
    state.org_events.send_replace(());
    Ok(answer)
}

async fn show(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let picture = session.read(&state.db, |conn, principal| {
        let member = profile::known(conn, &principal, &id)?;
        let found = match &member.avatar_media_id {
            Some(media) => media::load(conn, media)?,
            None => None,
        };
        found.ok_or_else(|| ApiError::not_found("avatar_not_found", "the member has no picture"))
    })?;
    // Another picture has another address, so this one may be kept for a day.
    let cache = "private, max-age=86400";
    media::serve(&state, picture, &method, &headers, cache).await
}
