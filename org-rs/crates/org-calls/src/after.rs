//! What the two of a call, and the agents that read their chat, do with it once it is over. They
//! play its recording and delete it, and they add, correct, read and delete a text of it.
use crate::recording::{self, Status};
use crate::routes::known;
use crate::rules::TranscriptState;
use crate::store::{self, Kept};
use crate::transcript::{self, Added};
use crate::watch::Errands;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::served::{serve, Served};
use org_core::settings::CALL;
use org_core::{acts, now_ms, ApiError, AppState, Principal};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::ErrorKind;
use tokio::fs::File;

/// As much as the content of any other artifact.
const TEXT_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn router() -> Router<AppState> {
    let text = get(read).put(add).delete(delete_text);
    Router::new()
        .route(
            "/v1/calls/{id}/recording",
            get(play).delete(delete_recording),
        )
        .route(
            "/v1/calls/{id}/transcript",
            text.layer(DefaultBodyLimit::max(TEXT_BYTES)),
        )
}

fn check_over(kept: &Kept) -> Result<(), ApiError> {
    if kept.call.state.is_over() {
        return Ok(());
    }
    Err(ApiError::conflict("call_not_over", "this call is not over"))
}

/// A call that is over, for somebody who may read it.
fn over(conn: &Connection, who: &Principal, call_id: &str) -> Result<Kept, ApiError> {
    let now = now_ms();
    let kept = known(conn, who, call_id, now)?.now(now);
    check_over(&kept)?;
    Ok(kept)
}

/// Changes what is left of a call, and says how it is then.
fn change<T>(
    state: &AppState,
    session: &Session,
    call_id: &str,
    act: impl FnOnce(&Connection, &Principal, &mut Kept, i64) -> Result<T, ApiError>,
) -> Result<(T, Value), ApiError> {
    let now = now_ms();
    let (done, call, errands) = session.write(&state.db, |conn, who| {
        let mut kept = known(conn, &who, call_id, now)?;
        let (done, errands) = store::change_after(conn, state, &mut kept, now, |kept| {
            check_over(kept)?;
            act(conn, &who, kept, now)
        })?;
        let call = store::described(conn, state, &kept, &who.user_id)?;
        Ok((done, call, errands))
    })?;
    state.org_events.send_replace(());
    Errands(errands).begin(state);
    Ok((done, call))
}

/// Whoever deletes something for both: one of the two, or an agent of theirs that may do it for
/// them.
fn deletes(conn: &Connection, who: &Principal) -> Result<Principal, ApiError> {
    match acts::owner(conn, who, &CALL)? {
        Some(owner) => Ok(owner),
        None => Session::require_person(who.clone()),
    }
}

fn no_recording() -> ApiError {
    ApiError::not_found("recording_not_found", "nothing was recorded of this call")
}

#[derive(Deserialize)]
struct Play {
    /// One of the two alone.
    speaker: Option<String>,
}

async fn play(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Query(Play { speaker }): Query<Play>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let speaker = speaker.as_deref();
    session.read(&state.db, |conn, who| {
        let kept = over(conn, &who, &id)?;
        match kept.recording.as_ref().map(|recording| recording.state) {
            Some(Status::Ready) => {}
            Some(Status::Processing) => {
                return Err(ApiError::conflict(
                    "recording_processing",
                    "this recording is not ready yet",
                ))
            }
            Some(Status::Deleted) => {
                return Err(ApiError::gone(
                    "recording_deleted",
                    "this recording was deleted",
                ))
            }
            Some(Status::Failed) | None => return Err(no_recording()),
        }
        if speaker.is_some_and(|who| !kept.call.is_of(who)) {
            return Err(ApiError::bad_request(
                "invalid_speaker",
                "speaker is one of the two people in the call",
            ));
        }
        Ok(())
    })?;
    let path = recording::file(&state, &id, speaker).ok_or_else(no_recording)?;
    let missing = |err: std::io::Error| match err.kind() {
        ErrorKind::NotFound => no_recording(),
        _ => ApiError::internal(format!("cannot read a recording: {err}")),
    };
    let file = File::open(path).await.map_err(missing)?;
    let what = Served {
        size_bytes: file.metadata().await.map_err(missing)?.len(),
        content_type: "audio/flac".to_string(),
        etag: match speaker {
            Some(speaker) => format!("\"{id}.{speaker}\""),
            None => format!("\"{id}\""),
        },
        cache: "no-store",
    };
    serve(what, async { Ok(file) }, &method, &headers).await
}

async fn delete_recording(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let ((), call) = change(&state, &session, &id, |conn, who, kept, _| {
        let by = deletes(conn, who)?;
        let room_id = &kept.call.room_id;
        let recording = kept.recording.as_mut();
        let recording = recording.filter(|recording| recording.state != Status::Failed);
        let recording = recording.ok_or_else(no_recording)?;
        // It may be gone already, and then it is for whoever deletes it again.
        if recording.is_kept() {
            recording.delete(Some(&by.user_id));
            let said = by.noting(json!({ "room_id": room_id }));
            let who = Some(by.user_id.as_str());
            store::audit(conn, &kept.call, who, "call.recording_delete", &said)?;
        }
        Ok(())
    })?;
    recording::forget(&state, &id);
    Ok(Json(json!({ "call": call })))
}

fn no_text() -> ApiError {
    ApiError::not_found(
        "transcript_not_found",
        "nobody has added a text to this call",
    )
}

async fn read(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let text = session.read(&state.db, |conn, who| {
        let kept = over(conn, &who, &id)?;
        if kept.call.transcript.state == TranscriptState::Deleted {
            return Err(ApiError::gone(
                "transcript_deleted",
                "this transcript was deleted",
            ));
        }
        transcript::described(conn, &kept)?.ok_or_else(no_text)
    })?;
    Ok(Json(text))
}

async fn add(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(added): Json<Added>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (is_new, call) = change(&state, &session, &id, |conn, who, kept, now| {
        // A Host needs no more for it than to read the chat. Where it was an agent, both are told
        // which one.
        if who.host_id.is_none() {
            Session::require_person(who.clone())?;
        }
        transcript::add(conn, &state, kept, who, added, now)
    })?;
    let status = match is_new {
        true => StatusCode::CREATED,
        false => StatusCode::OK,
    };
    Ok((status, Json(json!({ "call": call }))))
}

async fn delete_text(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let ((), call) = change(&state, &session, &id, |conn, who, kept, now| {
        let by = deletes(conn, who)?;
        match kept.call.transcript.state {
            TranscriptState::Deleted => Ok(()),
            _ => transcript::delete(conn, &state, kept, &by, now)?.ok_or_else(no_text),
        }
    })?;
    state.db.leave_no_trace()?;
    Ok(Json(json!({ "call": call })))
}
