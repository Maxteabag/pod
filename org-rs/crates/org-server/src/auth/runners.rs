//! Shared runners: an administrator makes one, hands its enrollment token to the machine, and can
//! take the runner back at any time.
use crate::members::Session;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, post};
use axum::{Json, Router};
use org_core::act_cards::{self, named, quoted};
use org_core::{
    now_ms, random_token_hex, record_audit, sha256_hex, ApiError, AppState, HOST_TOKEN_TTL_MS,
    RUNNER_ENROLLMENT_TTL_MS,
};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

const LONGEST_TTL_SECONDS: i64 = 30 * 24 * 3600;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/runners", post(create_runner).get(list_runners))
        .route("/v1/runners/enroll", post(enroll_runner))
        .route("/v1/runners/{id}", delete(revoke_runner))
}

#[derive(Debug, Deserialize)]
struct CreateRunnerRequest {
    name: String,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default = "default_ttl")]
    ttl_seconds: i64,
}

fn default_ttl() -> i64 {
    RUNNER_ENROLLMENT_TTL_MS / 1000
}

async fn create_runner(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<CreateRunnerRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !(1..=LONGEST_TTL_SECONDS).contains(&req.ttl_seconds) {
        return Err(ApiError::bad_request(
            "invalid_ttl",
            "an enrollment token lasts between one second and 30 days",
        ));
    }
    let now = now_ms();
    let expires_at = now + req.ttl_seconds * 1000;
    let runner_id = format!("run_{}", uuid::Uuid::new_v4().simple());
    let enrollment_token = format!("pod_enr_{}", random_token_hex(24));
    let token_hash = sha256_hex(enrollment_token.as_bytes());
    let groups_json = serde_json::to_string(&req.groups)?;

    state.db.write(|conn| {
        let principal = session.admin(conn)?;
        let name = req.name.trim();
        let (machine, org) = (quoted(name), &state.org_name);
        let of_groups = named("group", &req.groups);
        let of_groups = of_groups.map(|groups| format!(", with what {groups} may see"));
        let of_groups = of_groups.unwrap_or_default();
        let question = format!("Let the machine {machine} run agents for {org}{of_groups}?");
        let about = json!({"name":name,"groups":req.groups,"ttl_seconds":req.ttl_seconds});
        act_cards::only_with_a_yes(conn, &principal, question, about)?;
        conn.execute(
            "INSERT INTO runners (id, name, groups_json, enrollment_token_hash, enrolled,
                                  enrollment_expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            params![
                runner_id,
                req.name.trim(),
                groups_json,
                token_hash,
                expires_at,
                now
            ],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "runner.create",
            &runner_id,
            "success",
            &principal
                .noting(json!({"name": req.name, "groups": req.groups, "expires_at": expires_at})),
        )?;
        Ok(())
    })?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "runner_id": runner_id,
            "enrollment_token": enrollment_token,
            "expires_at": expires_at,
        })),
    ))
}

async fn list_runners(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Value>, ApiError> {
    let runners = session.read(&state.db, |conn, _| {
        session.admin_reads(conn)?;
        let now = now_ms();
        let mut stmt = conn.prepare(
            "SELECT id, name, groups_json, enrolled, revoked, enrollment_expires_at, created_at
             FROM runners ORDER BY created_at DESC, id",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let (enrolled, revoked): (bool, bool) = (r.get(3)?, r.get(4)?);
            let expires_at: i64 = r.get(5)?;
            let status = match (revoked, enrolled) {
                (true, _) => "revoked",
                (_, true) => "enrolled",
                _ if expires_at <= now => "expired",
                _ => "pending",
            };
            let groups: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
            out.push(json!({
                "id": r.get::<_, String>(0)?,
                "name": r.get::<_, String>(1)?,
                "groups": groups,
                "status": status,
                "expires_at": expires_at,
                "created_at": r.get::<_, i64>(6)?,
            }));
        }
        Ok(out)
    })?;
    Ok(Json(json!({ "runners": runners })))
}

/// Ends the runner's access, or the token it would have enrolled with. It cannot be undone; the
/// machine enrolls again as a new runner.
async fn revoke_runner(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let principal = session.admin(conn)?;
        if conn.execute("UPDATE runners SET revoked = 1 WHERE id = ?1", [&id])? == 0 {
            return Err(ApiError::not_found("runner_not_found", "runner not found"));
        }
        let tokens = conn.execute(
            "UPDATE tokens SET revoked = 1 WHERE kind = 'runner' AND host_id = ?1 AND revoked = 0",
            [&id],
        )?;
        let approvals = conn.execute(
            "UPDATE mcp_approvals SET status = 'expired' WHERE status IN ('pending','approved')
             AND requested_by_user_id = 'runner:' || ?1",
            [&id],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "runner.revoke",
            &id,
            "success",
            &principal.noting(json!({"tokens": tokens, "mcp_approvals": approvals})),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Deserialize)]
struct EnrollRunnerRequest {
    enrollment_token: String,
    host_public_key: Option<String>,
}

async fn enroll_runner(
    State(state): State<AppState>,
    Json(req): Json<EnrollRunnerRequest>,
) -> Result<Json<Value>, ApiError> {
    let token_hash = sha256_hex(req.enrollment_token.trim().as_bytes());
    let result = state.db.write(|conn| {
        let row: Option<(String, bool, i64)> = conn
            .query_row(
                "SELECT id, enrolled, enrollment_expires_at FROM runners
                 WHERE enrollment_token_hash = ?1 AND revoked = 0",
                params![token_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((runner_id, enrolled, expires_at)) = row else {
            return Err(ApiError::unauthorized(
                "invalid_enrollment_token",
                "runner enrollment token not found",
            ));
        };

        if enrolled {
            return Err(ApiError::conflict(
                "already_enrolled",
                "runner enrollment token already used",
            ));
        }

        let now = now_ms();
        if expires_at <= now {
            return Err(ApiError::gone(
                "enrollment_token_expired",
                "runner enrollment token expired",
            ));
        }
        let host_token = format!("pod_rtk_{}", random_token_hex(24));
        let host_token_hash = sha256_hex(host_token.as_bytes());

        conn.execute(
            "UPDATE runners SET enrolled = 1, host_public_key = ?1 WHERE id = ?2",
            params![req.host_public_key, runner_id],
        )?;
        conn.execute(
            "INSERT INTO tokens (token_hash, kind, user_id, device_id, host_id, revoked, used, expires_at, created_at)
             VALUES (?1, 'runner', NULL, NULL, ?2, 0, 0, ?3, ?4)",
            params![host_token_hash, runner_id, now + HOST_TOKEN_TTL_MS, now],
        )?;

        record_audit(
            conn,
            None,
            "runner.enroll",
            &runner_id,
            "success",
            &json!({}),
        )?;

        Ok(json!({
            "runner_id": runner_id,
            "host_token": host_token,
        }))
    })?;

    Ok(Json(result))
}
