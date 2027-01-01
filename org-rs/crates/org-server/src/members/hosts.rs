//! The Hosts of the caller, and which of them work for the caller in person.
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::record_me_updated;
use org_core::{hosts, record_audit, ApiError, AppState};
use org_rooms::telling_of_agents;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/hosts", get(list))
        .route("/v1/me/hosts/{id}", patch(change).delete(sign_out))
}

async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let hosts = session.read(&state.db, |conn, who| {
        hosts::list(conn, &Session::require_device(who)?.user_id)
    })?;
    Ok(Json(json!({ "hosts": hosts })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostPatch {
    for_owner: bool,
}

async fn change(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(patch): Json<HostPatch>,
) -> Result<Json<Value>, ApiError> {
    let host = state.db.write(|conn| {
        let person = session.person(conn)?;
        let host = telling_of_agents(conn, &state.org_id, &person.user_id, || {
            hosts::employ(conn, &person, &id, patch.for_owner)
        })?;
        record_me_updated(conn, &state.org_id, &person.user_id, "hosts")?;
        record_audit(
            conn,
            Some(&person.user_id),
            "member.host_update",
            &id,
            "success",
            &person.noting(json!({"fields": ["for_owner"]})),
        )?;
        Ok(host)
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({ "host": host })))
}

async fn sign_out(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.db.write(|conn| {
        let person = session.person(conn)?;
        let computer = telling_of_agents(conn, &state.org_id, &person.user_id, || {
            hosts::sign_out(conn, &person.user_id, &id)
        })?;
        record_audit(
            conn,
            Some(&person.user_id),
            "member.host_sign_out",
            &id,
            "success",
            &person.noting(json!({"revoked_device_id": computer})),
        )
    })?;
    state.org_events.send_replace(());
    Ok(StatusCode::NO_CONTENT)
}
