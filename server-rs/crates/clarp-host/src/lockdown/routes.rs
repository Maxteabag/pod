//! HTTP routes for Lockdown Mode: status, start/activate, extend, presets CRUD,
//! schedules CRUD, and notes + attachments CRUD.

use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::controls::{MutationCaller, owner_or_agent};
use crate::edge::{ApiError, App, Principal};
use crate::pairing::Scope;

use super::broadcast_changed;
use super::ending::end_lockdown;
use super::store::{LockdownAttachment, LockdownScope, StoreError};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/lockdown", get(get_lockdown).delete(end_lockdown))
        .route("/lockdown/start", post(start_lockdown))
        .route("/lockdown/activate", post(start_lockdown))
        .route("/lockdown/extend", post(extend_lockdown))
        .route("/lockdown/cancel", post(end_lockdown))
        .route("/lockdown/stop", post(end_lockdown))
        .route("/lockdown/unlock", post(end_lockdown))
        .route("/lockdown/presets", get(list_presets).post(create_preset))
        .route(
            "/lockdown/presets/{id}",
            patch(update_preset)
                .put(update_preset)
                .delete(delete_preset),
        )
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
        .route(
            "/lockdown/notes/{id}/attachments",
            post(add_note_attachment),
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

/// Who starts or extends a lockdown, or writes a note: the owner, or an agent that can prove
/// whose turn it is, which the Host's log names (feature `agent_expanded_capabilities`).
/// The end of one, presets, schedules and deleting a note are for [`require_owner_or_acting`].
async fn require_owner_or_agent(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    route: &str,
) -> Result<(), ApiError> {
    if *principal != Principal::Tools {
        return require_owner_or_full_device(principal);
    }
    let by = MutationCaller::from_request(app, principal, headers).await?;
    if by.agent_id().is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "verified_turn_required",
        ));
    }
    eprintln!("clarp-host: agent request: {route} ({})", by.actor);
    Ok(())
}

/// Who has the rest of a lockdown in hand: the owner, or an agent in its own name on a Host that
/// no organization manages. Answers who it is.
async fn require_owner_or_acting(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    what: &str,
) -> Result<String, ApiError> {
    let owner = require_owner_or_full_device(principal);
    let refusal = || ApiError::new(StatusCode::FORBIDDEN, "full device access required");
    owner_or_agent(app, principal, headers, what, owner.is_ok(), refusal).await
}

pub(super) fn map_store_error(err: StoreError, now_ms: i64) -> ApiError {
    match err {
        StoreError::BadInput(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        StoreError::CannotShorten { until_ms } => {
            let remaining_seconds = until_ms.saturating_sub(now_ms).saturating_add(999) / 1000;
            ApiError::custom(
                StatusCode::CONFLICT,
                "An active lockdown cannot be shortened",
                json!({
                    "ok": false,
                    "error": "cannot_shorten_lockdown",
                    "message": "An active lockdown cannot be shortened",
                    "until_ms": until_ms,
                    "remaining_seconds": remaining_seconds.max(0),
                }),
            )
        }
        StoreError::CannotModifyWhitelist => ApiError::custom(
            StatusCode::CONFLICT,
            "Active lockdown whitelist is frozen and cannot be expanded",
            json!({
                "ok": false,
                "error": "cannot_modify_active_whitelist",
                "message": "Active lockdown whitelist is frozen and cannot be expanded",
            }),
        ),
        StoreError::CannotModifyScope => ApiError::custom(
            StatusCode::CONFLICT,
            "Active lockdown scope is frozen and cannot be weakened or changed",
            json!({
                "ok": false,
                "error": "cannot_modify_active_scope",
                "message": "Active lockdown scope is frozen and cannot be weakened or changed",
            }),
        ),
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

/// `GET /lockdown`: full Lockdown state, presets, schedules, and notes.
async fn get_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let now_ms = app.clock.now_ms();
    // Ensure natural expiry or due schedules are reflected immediately on read.
    if let Some(summary) = app.lockdown.tick(now_ms) {
        broadcast_changed(&app, &summary, now_ms);
    }
    let doc = app
        .lockdown
        .document_for_caller(now_ms, principal.device_id())
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

#[derive(Debug, Deserialize)]
struct StartRequest {
    duration_seconds: Option<i64>,
    duration_minutes: Option<i64>,
    until_ms: Option<i64>,
    label: Option<String>,
    preset_id: Option<String>,
    allowed_sessions: Option<Vec<String>>,
    device_only: Option<bool>,
    scope: Option<String>,
    device_id: Option<String>,
}

fn device_name_for_id(app: &App, device_id: &str) -> Option<String> {
    app.fleet
        .directory()
        .devices
        .values()
        .find(|d| d.device_id == device_id)
        .map(|d| d.name.trim().to_string())
        .filter(|name| !name.is_empty())
}

struct ResolvedScope {
    scope: Option<LockdownScope>,
    device_id: Option<String>,
    device_name: Option<String>,
}

fn resolve_requested_scope(
    app: &App,
    principal: &Principal,
    req: &StartRequest,
) -> Result<ResolvedScope, ApiError> {
    let parsed_scope = match req.scope.as_deref() {
        Some(raw) => Some(LockdownScope::parse(raw).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "scope must be 'all_devices' or 'device'",
            )
        })?),
        None => None,
    };
    let requested_scope = match (req.device_only, parsed_scope) {
        (Some(true), Some(LockdownScope::AllDevices)) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "conflicting device_only=true and scope='all_devices'",
            ));
        }
        (Some(false), Some(LockdownScope::Device)) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "conflicting device_only=false and scope='device'",
            ));
        }
        (Some(true), _) => Some(LockdownScope::Device),
        (Some(false), _) => Some(LockdownScope::AllDevices),
        (None, scope) => scope,
    };

    if requested_scope == Some(LockdownScope::AllDevices) {
        return Ok(ResolvedScope {
            scope: requested_scope,
            device_id: None,
            device_name: None,
        });
    }

    match principal {
        Principal::Device { device_id, .. } => {
            if let Some(requested_id) = req
                .device_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                && requested_id != device_id
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "a paired device can only lock itself",
                ));
            }
            let device_name = device_name_for_id(app, device_id);
            Ok(ResolvedScope {
                scope: requested_scope,
                device_id: Some(device_id.clone()),
                device_name,
            })
        }
        Principal::Administrator | Principal::Tools => {
            let requested_id = req
                .device_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty());
            if requested_scope == Some(LockdownScope::Device) && requested_id.is_none() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "device_id is required when starting device-only lockdown from no paired device",
                ));
            }
            let device_name = requested_id.and_then(|id| device_name_for_id(app, id));
            Ok(ResolvedScope {
                scope: requested_scope,
                device_id: requested_id.map(str::to_string),
                device_name,
            })
        }
    }
}

/// `POST /lockdown/start` (and `/lockdown/activate`): activates Lockdown immediately for
/// `duration_seconds`, `duration_minutes`, or until `until_ms`, optionally freezing a preset,
/// explicit `allowed_sessions` whitelist, and per-device scope (`device_only` / `scope`).
/// While already locked, refuses any target `<= current until_ms`, whitelist expansion, or
/// scope modification with `409`.
async fn start_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(req): Json<StartRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_agent(&app, &principal, &headers, "POST /lockdown/start").await?;
    let resolved_scope = resolve_requested_scope(&app, &principal, &req)?;
    let now_ms = app.clock.now_ms();
    let duration_secs = match (req.duration_seconds, req.duration_minutes) {
        (Some(secs), _) => Some(secs),
        (None, Some(mins)) => Some(mins.saturating_mul(60)),
        (None, None) => None,
    };
    let target_until_ms = match (duration_secs, req.until_ms) {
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
        // Allow legacy clients that send both `duration_minutes` and `until_ms`: use `duration_secs`
        // only when `duration_seconds` wasn't conflictingly paired with `until_ms`.
        (Some(_), Some(until_ms)) if req.duration_seconds.is_none() => until_ms,
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "provide either duration_seconds or until_ms, not both",
            ));
        }
        (None, None) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "duration_seconds, duration_minutes, or until_ms is required",
            ));
        }
    };
    let summary = app
        .lockdown
        .start(
            now_ms,
            target_until_ms,
            req.label,
            req.preset_id,
            req.allowed_sessions,
            resolved_scope.scope,
            resolved_scope.device_id,
            resolved_scope.device_name,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    broadcast_changed(&app, &summary, now_ms);
    let doc = app
        .lockdown
        .document_for_caller(now_ms, principal.device_id())
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

#[derive(Debug, Deserialize)]
struct ExtendRequest {
    add_seconds: Option<i64>,
    duration_seconds: Option<i64>,
    add_minutes: Option<i64>,
    duration_minutes: Option<i64>,
    until_ms: Option<i64>,
}

/// `POST /lockdown/extend`: strictly extends an active lock (`new until_ms > current until_ms`).
async fn extend_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(req): Json<ExtendRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_agent(&app, &principal, &headers, "POST /lockdown/extend").await?;
    let now_ms = app.clock.now_ms();
    let current = app.lockdown.summary(now_ms);
    let Some(current_until) = current.until_ms.filter(|_| current.active) else {
        return Err(map_store_error(StoreError::NotActive, now_ms));
    };
    let add_secs = req
        .add_seconds
        .or(req.duration_seconds)
        .or_else(|| req.add_minutes.map(|m| m.saturating_mul(60)))
        .or_else(|| req.duration_minutes.map(|m| m.saturating_mul(60)));
    let target_until_ms = match (add_secs, req.until_ms) {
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
                "add_seconds, duration_seconds, add_minutes, or until_ms is required",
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
        .document_for_caller(now_ms, principal.device_id())
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!(doc)))
}

// MARK: - Presets

/// `GET /lockdown/presets`: lists all Lockdown presets (default first).
async fn list_presets(State(app): State<App>) -> Result<Json<serde_json::Value>, ApiError> {
    let now_ms = app.clock.now_ms();
    let presets = app
        .lockdown
        .list_presets()
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "presets": presets })))
}

#[derive(Debug, Deserialize)]
struct CreatePresetRequest {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    allowed_sessions: Vec<String>,
    #[serde(default = "default_preset_duration")]
    default_duration_mins: i64,
}

fn default_preset_duration() -> i64 {
    60
}

/// `POST /lockdown/presets`: creates a named Lockdown preset with an agent whitelist.
async fn create_preset(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(req): Json<CreatePresetRequest>,
) -> Result<Response, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "create lockdown preset").await?;
    let now_ms = app.clock.now_ms();
    let preset = app
        .lockdown
        .create_preset(
            now_ms,
            req.name,
            req.description,
            &req.allowed_sessions,
            req.default_duration_mins,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "preset": preset })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct UpdatePresetRequest {
    name: Option<String>,
    description: Option<String>,
    allowed_sessions: Option<Vec<String>>,
    default_duration_mins: Option<i64>,
}

/// `PUT`/`PATCH /lockdown/presets/{id}`: updates a preset. Never alters an active lock's whitelist.
async fn update_preset(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdatePresetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "edit lockdown preset").await?;
    let now_ms = app.clock.now_ms();
    let preset = app
        .lockdown
        .update_preset(
            now_ms,
            &id,
            req.name,
            req.description,
            req.allowed_sessions,
            req.default_duration_mins,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "preset": preset })))
}

/// `DELETE /lockdown/presets/{id}`: deletes a custom preset. Never alters an active lock.
async fn delete_preset(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "delete lockdown preset").await?;
    let now_ms = app.clock.now_ms();
    app.lockdown
        .delete_preset(&id)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

// MARK: - Schedules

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
    headers: HeaderMap,
    Json(req): Json<CreateScheduleRequest>,
) -> Result<Response, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "create lockdown schedule").await?;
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
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "edit lockdown schedule").await?;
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
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "delete lockdown schedule").await?;
    let now_ms = app.clock.now_ms();
    app.lockdown
        .delete_schedule(&id)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

// MARK: - Notes & Attachments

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
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<LockdownAttachment>,
}

/// `POST /lockdown/notes`: captures a lightweight idea/note (with optional image/file attachments).
async fn create_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(req): Json<CreateNoteRequest>,
) -> Result<Response, ApiError> {
    require_owner_or_agent(&app, &principal, &headers, "POST /lockdown/notes").await?;
    let now_ms = app.clock.now_ms();
    let note = app
        .lockdown
        .create_note(now_ms, &req.text, req.attachments)
        .map_err(|e| map_store_error(e, now_ms))?;
    crate::janitors::capture_ready(&app).await;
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
    attachments: Option<Vec<LockdownAttachment>>,
}

/// `PATCH /lockdown/notes/{id}`: edits a note, updates attachments, or marks it processed.
async fn update_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateNoteRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_agent(&app, &principal, &headers, "PATCH /lockdown/notes/{id}").await?;
    let now_ms = app.clock.now_ms();
    let (note, added) = app
        .lockdown
        .update_note(
            now_ms,
            &id,
            req.text.as_deref(),
            req.processed,
            req.attachments,
        )
        .map_err(|e| map_store_error(e, now_ms))?;
    if added {
        crate::janitors::capture_ready(&app).await;
    }
    Ok(Json(json!({ "ok": true, "note": note })))
}

/// `POST /lockdown/notes/{id}/attachments`: appends an uploaded image/file to an existing note.
async fn add_note_attachment(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(attachment): Json<LockdownAttachment>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_agent(
        &app,
        &principal,
        &headers,
        "POST /lockdown/notes/{id}/attachments",
    )
    .await?;
    let now_ms = app.clock.now_ms();
    let (note, added) = app
        .lockdown
        .add_note_attachment(now_ms, &id, attachment)
        .map_err(|e| map_store_error(e, now_ms))?;
    if added {
        crate::janitors::capture_ready(&app).await;
    }
    Ok(Json(json!({ "ok": true, "note": note })))
}

/// `DELETE /lockdown/notes/{id}`: deletes a note.
async fn delete_note(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_owner_or_acting(&app, &principal, &headers, "delete lockdown note").await?;
    let now_ms = app.clock.now_ms();
    app.lockdown
        .delete_note(&id)
        .map_err(|e| map_store_error(e, now_ms))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}
