//! The Hosts of the caller, and which of them work for the caller in person. An administrator sees
//! and signs out those of others too.
use super::{account, protect_owner};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, patch};
use axum::{Json, Router};
use org_core::act_cards::{self, quoted};
use org_core::auth::Session;
use org_core::events::record_me_updated;
use org_core::{acts, devices, hosts, record_audit, ApiError, AppState, Principal};
use org_rooms::telling_of_agents;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/hosts", get(list))
        .route("/v1/me/hosts/{id}", patch(change).delete(sign_out))
        .route("/v1/users/{id}/hosts", get(list_of_member))
        .route("/v1/users/{id}/hosts/{host}", delete(sign_out_of_member))
}

async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let hosts = session.read(&state.db, |conn, who| {
        hosts::list(conn, &acts::reads_in_person(conn, who)?.user_id)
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
        let person = session.themselves(conn)?;
        if patch.for_owner {
            let host = hosts::own(conn, &person.user_id, &id)?;
            let name = quoted(host["name"].as_str().unwrap_or(&id));
            let whose = match host["managed"].as_bool() {
                Some(true) => format!(", which {} runs and can read,", state.org_name),
                _ => String::new(),
            };
            let question = format!("Let the agents on {name}{whose} work for you in person?");
            let about = json!({"host_id":id,"host_name":host["name"],"managed":host["managed"],
                "for_owner":true});
            act_cards::only_with_a_yes(conn, &person, question, about)?;
        }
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
        let person = session.themselves(conn)?;
        end(conn, &state.org_id, &person, &person.user_id, &id)
    })?;
    state.org_events.send_replace(());
    Ok(StatusCode::NO_CONTENT)
}

/// Signs this Host of a member out, because this person says so.
fn end(
    conn: &Connection,
    org_id: &str,
    person: &Principal,
    user_id: &str,
    host_id: &str,
) -> Result<(), ApiError> {
    let sign_out = || hosts::sign_out(conn, user_id, host_id);
    let computer = telling_of_agents(conn, org_id, user_id, || {
        devices::signed_out_by(conn, person, user_id, sign_out)
    })?;
    let said = json!({"target_user_id": user_id, "revoked_device_id": computer});
    record_audit(
        conn,
        Some(&person.user_id),
        "member.host_sign_out",
        host_id,
        "success",
        &person.noting(said),
    )?;
    Ok(())
}

/// Whether this administrator manages this member. An owner is managed by owners alone.
fn manages(conn: &Connection, person: &Principal, user_id: &str) -> Result<(), ApiError> {
    let (role, _) = account(conn, user_id)?;
    protect_owner(person, &role)
}

async fn list_of_member(
    State(state): State<AppState>,
    session: Session,
    Path(user_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let hosts = state.db.with_conn(|conn| {
        manages(conn, &session.admin_reads(conn)?, &user_id)?;
        hosts::list_for_administrator(conn, &user_id)
    })?;
    Ok(Json(json!({ "hosts": hosts })))
}

async fn sign_out_of_member(
    State(state): State<AppState>,
    session: Session,
    Path((user_id, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    state.db.write(|conn| {
        let person = session.admin(conn)?;
        manages(conn, &person, &user_id)?;
        end(conn, &state.org_id, &person, &user_id, &id)
    })?;
    state.org_events.send_replace(());
    Ok(StatusCode::NO_CONTENT)
}
