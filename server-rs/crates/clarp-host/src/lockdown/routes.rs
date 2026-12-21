//! HTTP routes for Lockdown Mode: status, start, extend, schedules CRUD, and notes CRUD.

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::edge::{ApiError, App, Principal};
use crate::pairing::Scope;

use super::broadcast_changed;
use super::store::StoreError;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/lockdown", get(get_lockdown).delete(refuse_cancel))
        .route("/lockdown/start", post(start_lockdown))
        .route("/lockdown/extend", post(extend_lockdown))
        .route("/lockdown/cancel", post(refuse_cancel))
        .route("/lockdown/stop", post(refuse_cancel))
        .route("/lockdown/unlock", post(refuse_cancel))
        .route("/lockdown/schedules", post(create_schedule))
        .route(
            "/lockdown/schedules/{id}",
            patch(update_schedule).delete(delete_schedule),
        )
        .route("/lockdown/notes", get(list_notes).post(create_note))
        .route(
            "/lockdown/notes/{id}",
            patch(update_note).delete(delete_note),
        )
}

fn require_owner_or_full_device(principal: &Principal) -> Result<(), ApiError> {
    match principal {
        Principal::Administrator
        | Principal::Device {
            scope: Scope::Full, ..
        } => Ok(()),
        _ => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "full device access required",
        )),
    }
}

fn map_store_error(err: StoreError, now_ms: i64) -> ApiError {
    match err {
        StoreError::BadInput(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        StoreError::CannotShorten { until_ms } => {
            let remaining_seconds = until_ms.saturating_sub(now_ms).saturating_add(999) / 1000;
            ApiError::custom(
                StatusCode::CONFLICT,
                "An active lockdown cannot be shortened or cancelled",
                json!({
                    "ok": false,
                    "error": "cannot_shorten_lockdown",
                    "message": "An active lockdown cannot be shortened or cancelled",
                    "until_ms": until_ms,
                    "remaining_seconds": remaining_seconds.max(0),
                }),
            )
        }
        StoreError::NotActive => ApiError::custom(
            StatusCode::CONFLICT,
            "Lockdown is not currently active",
            json!({
                "ok": false,
                "error": "lockdown_not_active",
                "message": "Lockdown is not currently active",
            }),
        ),
        StoreError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        StoreError::Db(msg) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg),
    }
}

/// `GET /lockdown`: full Lockdown state, schedules, and notes.
async fn get_lockdown(State(app): State<App>) -> Result<Json<serde_json::Value>, ApiError> {
    let now_ms = app.clock.now_ms();
    // Ensure natural expiry or due schedules are reflected immediately on read.
    if let Some(summary) = app.lockdown.tick(now_ms) {
        broadcast_changed(&app, &summary, now_ms);
    }
    let doc = app
        .lockdown
        .document(now_ms)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

/// Explicitly refuses any attempt to cancel, stop, or unlock an active (or any) lockdown.
async fn refuse_cancel(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
) -> Result<Response, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let summary = app.lockdown.summary(now_ms);
    Ok((
        StatusCode::FORBIDDEN,
        Json(json!({
            "ok": false,
            "error": "lockdown_cannot_be_cancelled",
            "message": "Active lockdown cannot be cancelled, shortened, or bypassed",
            "active": summary.active,
            "until_ms": summary.until_ms,
            "remaining_seconds": summary.remaining_seconds,
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct StartRequest {
    duration_seconds: Option<i64>,
    until_ms: Option<i64>,
    label: Option<String>,
}

/// `POST /lockdown/start`: activates Lockdown immediately for `duration_seconds` or until `until_ms`.
/// While already locked, refuses any target `<= current until_ms` with `409 Conflict`.
async fn start_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<StartRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let target_until_ms = match (req.duration_seconds, req.until_ms) {
        (Some(secs), None) => {
            if secs <= 0 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "duration_seconds must be positive",
                ));
            }
            now_ms.saturating_add(secs.saturating_mul(1000))
        }
        (None, Some(until_ms)) => until_ms,
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "provide either duration_seconds or until_ms, not both",
            ));
        }
        (None, None) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "duration_seconds or until_ms is required",
            ));
        }
    };
    let summary = app
        .lockdown
        .start(now_ms, target_until_ms, req.label)
        .map_err(|e| map_store_error(e, now_ms))?;
    broadcast_changed(&app, &summary, now_ms);
    let doc = app
        .lockdown
        .document(now_ms)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

#[derive(Debug, Deserialize)]
struct ExtendRequest {
    add_seconds: Option<i64>,
    duration_seconds: Option<i64>,
    until_ms: Option<i64>,
}

/// `POST /lockdown/extend`: strictly extends an active lock (`new until_ms > current until_ms`).
async fn extend_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<ExtendRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let current = app.lockdown.summary(now_ms);
    let Some(current_until) = current.until_ms.filter(|_| current.active) else {
        return Err(map_store_error(StoreError::NotActive, now_ms));
    };
    let add = req.add_seconds.or(req.duration_seconds);
    let target_until_ms = match (add, req.until_ms) {
        (Some(secs), None) => {
            if secs <= 0 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "add_seconds must be positive",
                ));
            }
            current_until.saturating_add(secs.saturating_mul(1000))
        }
        (None, Some(until_ms)) => until_ms,
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "provide either add_seconds/duration_seconds or until_ms, not both",
            ));
        }
        (None, None) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "add_seconds, duration_seconds, or until_ms is required",
            ));
        }
    };
    let summary = app
        .lockdown
        .extend(now_ms, target_until_ms)
        .map_err(|e| map_store_error(e, now_ms))?;
    broadcast_changed(&app, &summary, now_ms);
    let doc = app
        .lockdown
        .document(now_ms)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

#[derive(Debug, Deserialize)]
struct CreateScheduleRequest {
    #[serde(default)]
    name: String,
    #[serde(default = "default_true")]
    enabled: bool,
    days: Vec<u8>,
    start_time: String,
    end_time: String,
    #[serde(default)]
    timezone: String,
}

fn default_true() -> bool {
    true
}

/// `POST /lockdown/schedules`: creates a recurring schedule.
async fn create_schedule(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<CreateScheduleRequest>,
) -> Result<Response, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let schedule = app
        .lockdown
        .create_schedule(
            now_ms,
            req.name,
            req.enabled,
            &req.days,
            &req.start_time,
            &req.end_time,
            &req.timezone,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    if let Some(summary) = app.lockdown.tick(now_ms) {
        broadcast_changed(&app, &summary, now_ms);
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "schedule": schedule })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct UpdateScheduleRequest {
    name: Option<String>,
    enabled: Option<bool>,
    days: Option<Vec<u8>>,
    start_time: Option<String>,
    end_time: Option<String>,
    timezone: Option<String>,
}

/// `PATCH /lockdown/schedules/{id}`: freely edits a future schedule. Never weakens an active lock.
async fn update_schedule(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let schedule = app
        .lockdown
        .update_schedule(
            now_ms,
            &id,
            req.name,
            req.enabled,
            req.days,
            req.start_time,
            req.end_time,
            req.timezone,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    if let Some(summary) = app.lockdown.tick(now_ms) {
        broadcast_changed(&app, &summary, now_ms);
    }
    Ok(Json(json!({ "ok": true, "schedule": schedule })))
}

/// `DELETE /lockdown/schedules/{id}`: freely deletes a future schedule. Never weakens an active lock.
async fn delete_schedule(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    app.lockdown
        .delete_schedule(&id)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

/// `GET /lockdown/notes`: lists all Lockdown notes (newest first). Always open during Lockdown.
async fn list_notes(State(app): State<App>) -> Result<Json<serde_json::Value>, ApiError> {
    let now_ms = app.clock.now_ms();
    let notes = app
        .lockdown
        .list_notes()
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "notes": notes })))
}

#[derive(Debug, Deserialize)]
struct CreateNoteRequest {
    text: String,
}

/// `POST /lockdown/notes`: captures a lightweight idea/note without prompting agents.
async fn create_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<CreateNoteRequest>,
) -> Result<Response, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let note = app
        .lockdown
        .create_note(now_ms, &req.text)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "note": note })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct UpdateNoteRequest {
    text: Option<String>,
    processed: Option<bool>,
}

/// `PATCH /lockdown/notes/{id}`: edits a note or marks it processed.
async fn update_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<UpdateNoteRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    let note = app
        .lockdown
        .update_note(now_ms, &id, req.text.as_deref(), req.processed)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "note": note })))
}

/// `DELETE /lockdown/notes/{id}`: deletes a note.
async fn delete_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_full_device(&principal)?;
    let now_ms = app.clock.now_ms();
    app.lockdown
        .delete_note(&id)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}
