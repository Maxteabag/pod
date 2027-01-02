//! The devices of the caller. One that somebody else let in reads no direct messages until the
//! member allows it, on a device that they already use.
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::settings::DECIDE;
use org_core::{acts, devices, record_audit, ApiError, AppState};
use serde_json::{json, Value};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/devices", get(list))
        .route("/v1/me/devices/{id}/approve", post(approve))
        .route("/v1/me/devices/start-fresh", post(start_fresh))
}

async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let devices = session.read(&state.db, |conn, principal| {
        devices::list(conn, &acts::reads_in_person(conn, principal)?)
    })?;
    Ok(Json(json!({"devices": devices})))
}

async fn approve(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let device = state.db.write(|conn| {
        let person = session.person(conn)?;
        acts::only_if_asked(conn, &person, &DECIDE)?;
        let device = devices::approve(conn, &person, &id)?;
        record_audit(
            conn,
            Some(&person.user_id),
            "member.device_approve",
            &id,
            "success",
            &person.noting(json!({"private_from_ms": device["private_from_ms"]})),
        )?;
        Ok(device)
    })?;
    Ok(Json(json!({"device": device})))
}

async fn start_fresh(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Value>, ApiError> {
    let device = state.db.write(|conn| {
        let person = Session::require_app(session.principal(conn)?)?;
        acts::only_if_asked(conn, &person, &DECIDE)?;
        let (device, changed) = devices::start_fresh(conn, &person)?;
        if changed {
            org_rooms::tell_of_new_device(conn, &state.org_id, &person)?;
            record_audit(
                conn,
                Some(&person.user_id),
                "member.device_start_fresh",
                person.device_id.as_deref().unwrap_or_default(),
                "success",
                &person.noting(json!({"private_from_ms": device["private_from_ms"]})),
            )?;
        }
        Ok(device)
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({"device": device})))
}
