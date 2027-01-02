mod device_asks;
mod device_codes;
mod invites;
mod join_page;
mod runners;
use crate::members::Session;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use org_core::renewal::{self, Renewal};
use org_core::settings::DECIDE;
use org_core::{
    acts, constant_time_eq, devices, get_meta_conn, hosts, now_ms, people, random_token_hex,
    random_user_code, record_audit, set_meta_conn, sha256_hex, ApiError, AppState, DeviceKind,
    NewDevice, Role, SignedIn, UserProfile, HOST_TOKEN_TTL_MS,
};
use org_rooms::telling_of_agents;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/bootstrap", post(bootstrap))
        .merge(invites::router())
        .merge(device_codes::router())
        .merge(device_asks::router())
        .route("/join", get(join_page::show))
        .route("/v1/auth/refresh", post(refresh_token))
        .route("/v1/devices/{device_id}", delete(revoke_device))
        .route("/v1/auth/device/start", post(device_start))
        .route("/v1/auth/device/approve", post(device_approve))
        .route("/v1/auth/device/poll", post(device_poll))
        .merge(runners::router())
}

#[derive(Debug, Deserialize)]
struct BootstrapRequest {
    bootstrap_token: String,
    display_name: String,
    email: String,
    device_name: String,
    device_public_key: Option<String>,
    device_kind: Option<String>,
    transcription_text_version: Option<Value>,
}

/// The answer to somebody who signed in: who they are, and what their device needs.
pub(crate) fn signed_in(user: &UserProfile, device: SignedIn) -> Value {
    let mut answer = device.answer();
    answer["user"] = json!(user);
    answer
}

async fn bootstrap(
    State(state): State<AppState>,
    Json(req): Json<BootstrapRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.email.trim().is_empty() || req.display_name.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_input",
            "email and display_name are required",
        ));
    }
    let kind = DeviceKind::said(req.device_kind.as_deref())?;

    let result = state.db.write(|conn| {
        let already_bootstrapped = get_meta_conn(conn, "bootstrapped")?.as_deref() == Some("1");
        let owner_count: i64 = conn.query_row(
            "SELECT COUNT(1) FROM users WHERE role = 'org_owner'",
            [],
            |row| row.get(0),
        )?;
        if already_bootstrapped || owner_count > 0 {
            return Err(ApiError::conflict(
                "already_bootstrapped",
                "organization already has an org_owner",
            ));
        }

        let expected_hash = get_meta_conn(conn, "bootstrap_token_hash")?.ok_or_else(|| {
            ApiError::unauthorized("invalid_bootstrap_token", "bootstrap token not configured")
        })?;
        let provided_hash = sha256_hex(req.bootstrap_token.as_bytes());
        if !constant_time_eq(provided_hash.as_bytes(), expected_hash.as_bytes()) {
            record_audit(
                conn,
                None,
                "auth.bootstrap",
                "org",
                "denied",
                &json!({"reason": "bad_bootstrap_token"}),
            )?;
            // Commit the denial audit and any replay revocations.
            return Ok(None);
        }

        let now = now_ms();
        let user_id = format!("usr_{}", uuid::Uuid::new_v4().simple());
        let name = people::given_name(&req.display_name, &req.email);
        conn.execute(
            "INSERT INTO users (id, email, display_name, role, active, created_at)
             VALUES (?1, ?2, ?3, 'org_owner', 1, ?4)",
            params![user_id, req.email.trim(), name, now],
        )?;
        let device = NewDevice {
            user_id: &user_id,
            name: &req.device_name,
            public_key: req.device_public_key.as_deref(),
            kind,
            private_from_ms: Some(0),
            by_login: false,
            let_in_by: None,
        };
        let device = device.sign_in(conn)?;
        let shown = req.transcription_text_version.as_ref();
        org_calls::joined(conn, &state, &user_id, kind, shown)?;
        set_meta_conn(conn, "bootstrapped", "1")?;
        conn.execute(
            "DELETE FROM org_meta WHERE key = 'bootstrap_token_hash'",
            [],
        )?;

        record_audit(
            conn,
            Some(&user_id),
            "auth.bootstrap",
            &user_id,
            "success",
            &json!({"device_id": device.device_id}),
        )?;

        let user = UserProfile {
            id: user_id,
            email: req.email.trim().to_string(),
            display_name: name,
            role: Role::OrgOwner,
            active: true,
            groups: Vec::new(),
            admin_groups: Vec::new(),
        };

        Ok(Some(signed_in(&user, device)))
    })?;

    result
        .map(Json)
        .ok_or_else(|| ApiError::unauthorized("invalid_bootstrap_token", "invalid bootstrap token"))
}

#[derive(Debug, Deserialize)]
struct RefreshRequest {
    refresh_token: String,
    device_kind: Option<String>,
}

async fn refresh_token(
    State(state): State<AppState>,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<Value>, ApiError> {
    // Before the token is used up by a request that has to be sent again.
    let kind = DeviceKind::said(req.device_kind.as_deref())?;
    let token_hash = sha256_hex(req.refresh_token.trim().as_bytes());
    let result = state.db.write(|conn| {
        let invalid = |message| ApiError::unauthorized("invalid_refresh_token", message);
        let shown =
            renewal::shown(conn, &token_hash)?.ok_or_else(|| invalid("refresh token not found"))?;
        let (uid, device) = (shown.user_id.as_deref(), shown.device_id.as_deref());
        let uid = uid.ok_or_else(|| invalid("missing user"))?;
        let device = device.ok_or_else(|| invalid("missing device"))?;

        // Whoever was taken out has no use for the advice to sign in again.
        let user_active: Option<i64> = conn
            .query_row(
                "SELECT active FROM users WHERE id = ?1",
                params![uid],
                |r| r.get(0),
            )
            .optional()?;
        if user_active != Some(1) {
            return Err(ApiError::unauthorized("user_inactive", "user is inactive"));
        }

        let (tokens, again) = match renewal::renew(conn, &shown, uid, device)? {
            Renewal::Tokens(tokens, again) => (tokens, again),
            Renewal::Over => {
                let message = "refresh token is revoked or expired";
                let over = ApiError::unauthorized("refresh_token_revoked", message);
                return Err(over.with("signed_out_by", shown.ended_by));
            }
            Renewal::UsedTwice => {
                // Nobody can tell which of the two is the member, so it is as if it were stolen.
                let out = telling_of_agents(conn, &state.org_id, uid, || {
                    devices::sign_out_stolen(conn, uid, device, None)
                })?;
                // The log is kept for good, and whoever has the token may show it without end.
                if out.is_news() {
                    record_audit(
                        conn,
                        Some(uid),
                        "auth.refresh_reuse",
                        device,
                        "denied",
                        &json!({
                            "reason": "refresh_token_reuse",
                            "revoked_device_ids": out.devices,
                            "revoked_host_ids": out.hosts,
                        }),
                    )?;
                }
                // Not an error yet, for with that nothing of this would be kept.
                return Ok(None);
            }
        };
        devices::declare(conn, device, kind)?;
        record_audit(
            conn,
            Some(uid),
            "auth.refresh",
            device,
            "success",
            &json!({"again": again}),
        )?;

        Ok(Some(
            SignedIn::with(conn, device.to_string(), tokens)?.answer(),
        ))
    })?;

    result.map(Json).ok_or_else(|| {
        // The member's other devices hear of it now.
        state.org_events.send_replace(());
        ApiError::unauthorized("refresh_token_reused", "refresh token was already used")
    })
}

#[derive(Debug, Deserialize)]
struct SignOut {
    /// Somebody else has it, or may have it.
    #[serde(default)]
    stolen: bool,
    /// Other devices of the same member, with commas between them, that go in the same step.
    #[serde(default)]
    also: String,
}

fn owner_of(conn: &Connection, device_id: &str) -> Result<String, ApiError> {
    conn.query_row(
        "SELECT user_id FROM devices WHERE id = ?1",
        [device_id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| ApiError::not_found("device_not_found", "device not found"))
}

async fn revoke_device(
    State(state): State<AppState>,
    session: Session,
    Path(device_id): Path<String>,
    Query(SignOut { stolen, also }): Query<SignOut>,
) -> Result<Json<Value>, ApiError> {
    let out = state.db.write(|conn| {
        let who = session.principal(conn)?;
        let owner_user_id = owner_of(conn, &device_id)?;
        let principal = match owner_user_id == who.user_id {
            true => session.in_person(conn)?,
            false => session.admin(conn)?,
        };
        let (target_role, _) = crate::members::account(conn, &owner_user_id)?;
        crate::members::protect_owner(&principal, &target_role)?;

        // The one on which it is said is in the member's own hand.
        let said_on = principal.device_id.as_deref();
        let also = also.split(',').filter(|id| !id.is_empty());
        let also: Vec<&str> = also.filter(|id| Some(*id) != said_on).collect();
        for id in &also {
            if owner_of(conn, id)? != owner_user_id {
                return Err(ApiError::not_found("device_not_found", "device not found"));
            }
        }
        let sign_out = |id: &str| match stolen {
            true => devices::sign_out_stolen(conn, &owner_user_id, id, said_on),
            false => devices::sign_out(conn, &owner_user_id, id),
        };
        let all_out = || {
            let mut out = sign_out(&device_id)?;
            for id in &also {
                out.add(id.to_string(), sign_out(id)?);
            }
            Ok(out)
        };
        let all_out = || devices::signed_out_by(conn, &principal, &owner_user_id, all_out);
        let out = telling_of_agents(conn, &state.org_id, &owner_user_id, || {
            devices::leaving_an_app(conn, &principal, &owner_user_id, all_out)
        })?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "auth.device_revoke",
            &device_id,
            "success",
            &principal.noting(json!({
                "target_user_id": owner_user_id,
                "stolen": stolen,
                "revoked_device_ids": out.devices,
                "revoked_host_ids": out.hosts,
            })),
        )?;
        Ok(out)
    })?;
    state.org_events.send_replace(());

    Ok(Json(json!({
        "ok": true,
        "revoked_device_ids": out.devices,
        "revoked_host_ids": out.hosts,
    })))
}

#[derive(Debug, Deserialize)]
struct DeviceStartRequest {
    host_name: String,
    host_public_key: Option<String>,
    #[serde(default = "default_device_mode")]
    mode: String,
}

fn default_device_mode() -> String {
    "personal".to_string()
}

/// An approved code holds the Host's token in the clear for the minutes it is good, and anyone may
/// ask for a code. One that expired is told so for an hour, and then is not kept.
fn forget_expired_device_codes(conn: &Connection, now: i64) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE device_auth_sessions SET host_token = NULL
         WHERE expires_at <= ?1 AND host_token IS NOT NULL",
        [now],
    )?;
    conn.execute(
        "DELETE FROM device_auth_sessions WHERE expires_at < ?1",
        [now - 60 * 60 * 1000],
    )?;
    Ok(())
}

/// Refuses what is longer than anybody needs, where it is kept of somebody who is not signed in.
pub(crate) fn short(field: &str, text: &str, most: usize) -> Result<(), ApiError> {
    if text.chars().count() <= most {
        return Ok(());
    }
    Err(ApiError::bad_request(
        format!("invalid_{field}"),
        format!("{field} has at most {most} characters"),
    ))
}

async fn device_start(
    State(state): State<AppState>,
    Json(req): Json<DeviceStartRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.mode != "personal" && req.mode != "runner" {
        return Err(ApiError::bad_request(
            "invalid_mode",
            "mode must be 'personal' or 'runner'",
        ));
    }
    short("host_name", &req.host_name, 200)?;
    if req.host_name.trim().contains(people::is_hidden) {
        let message = "host_name has visible characters";
        return Err(ApiError::bad_request("invalid_host_name", message));
    }
    let key = req.host_public_key.as_deref().unwrap_or_default();
    short("host_public_key", key, 1000)?;

    let now = now_ms();
    let expires_in = 300i64;
    let device_code = format!("dc_{}", random_token_hex(24));
    let user_code = random_user_code();

    state.db.write(|conn| {
        forget_expired_device_codes(conn, now)?;
        conn.execute(
            "INSERT INTO device_auth_sessions (device_code, user_code, host_name, host_public_key, mode, status, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7)",
            params![
                device_code,
                user_code,
                req.host_name.trim(),
                req.host_public_key,
                req.mode,
                now + expires_in * 1000,
                now
            ],
        )?;
        Ok(())
    })?;

    Ok(Json(json!({
        "device_code": device_code,
        "user_code": user_code,
        "expires_in": expires_in,
        "interval": 2,
    })))
}

#[derive(Debug, Deserialize)]
struct DeviceApproveRequest {
    user_code: String,
}

/// A computer that shows a code and waits to be approved.
struct Computer {
    device_code: String,
    user_code: String,
    name: String,
    expires_at: i64,
}

/// The one that shows this code.
fn waiting_computer(conn: &Connection, typed: &str) -> Result<Computer, ApiError> {
    let found = conn
        .query_row(
            "SELECT device_code, user_code, host_name, expires_at, status
             FROM device_auth_sessions WHERE user_code = ?1",
            [typed.trim().to_uppercase()],
            |row| {
                let computer = Computer {
                    device_code: row.get(0)?,
                    user_code: row.get(1)?,
                    name: row.get(2)?,
                    expires_at: row.get(3)?,
                };
                Ok((computer, row.get::<_, String>(4)?))
            },
        )
        .optional()?;
    let Some((computer, status)) = found else {
        return Err(ApiError::not_found(
            "user_code_not_found",
            "device authorization code not found",
        ));
    };
    if computer.expires_at <= now_ms() {
        return Err(ApiError::gone(
            "device_code_expired",
            "device authorization code expired",
        ));
    }
    if status != "pending" {
        return Err(ApiError::conflict(
            "already_approved",
            "device authorization already completed",
        ));
    }
    Ok(computer)
}

async fn device_approve(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<DeviceApproveRequest>,
) -> Result<Json<Value>, ApiError> {
    let host_id = state.db.write(|conn| {
        let principal = session.human(conn)?;
        if principal.is_external_guest() {
            return Err(ApiError::forbidden(
                "forbidden",
                "external guests cannot approve pod-host devices",
            ));
        }
        // It works for the member from then on.
        acts::only_if_asked(conn, &principal, &DECIDE)?;
        let now = now_ms();
        forget_expired_device_codes(conn, now)?;
        let computer = waiting_computer(conn, &req.user_code)?;

        let host_id = format!("hst_{}", uuid::Uuid::new_v4().simple());
        let host_token = format!("pod_ht_{}", random_token_hex(24));
        let host_token_hash = sha256_hex(host_token.as_bytes());

        conn.execute(
            "INSERT INTO tokens (token_hash, kind, user_id, device_id, host_id, revoked, used,
                                 expires_at, created_at, approved_by_device_id)
             VALUES (?1, 'host', ?2, NULL, ?3, 0, 0, ?4, ?5, ?6)",
            params![
                host_token_hash,
                principal.user_id,
                host_id,
                now + HOST_TOKEN_TTL_MS,
                now,
                principal.device_id
            ],
        )?;

        conn.execute(
            "UPDATE device_auth_sessions
             SET status = 'approved', approved_by_user_id = ?1, host_id = ?2, host_token = ?3
             WHERE device_code = ?4",
            params![principal.user_id, host_id, host_token, computer.device_code],
        )?;

        hosts::came(conn, &principal.user_id, &host_id, &computer.name)?;
        device_asks::settle(conn, &state.org_id, &principal.user_id, &computer.user_code)?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "auth.device_approve",
            &host_id,
            "success",
            &principal.noting(json!({"user_code": computer.user_code})),
        )?;

        Ok(host_id)
    })?;

    Ok(Json(json!({
        "ok": true,
        "host_id": host_id,
    })))
}

#[derive(Debug, Deserialize)]
struct DevicePollRequest {
    device_code: String,
}

struct DevicePollRow {
    status: String,
    approved_by: Option<String>,
    host_id: Option<String>,
    host_token: Option<String>,
    expires_at: i64,
}

async fn device_poll(
    State(state): State<AppState>,
    Json(req): Json<DevicePollRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let org_id = state.org_id.clone();
    let org_public_key = state.signing_key.public_key_b64();

    state.db.with_conn(|conn| {
        let row: Option<DevicePollRow> = conn
            .query_row(
                "SELECT status, approved_by_user_id, host_id, host_token, expires_at
                 FROM device_auth_sessions WHERE device_code = ?1",
                params![req.device_code.trim()],
                |r| {
                    Ok(DevicePollRow {
                        status: r.get(0)?,
                        approved_by: r.get(1)?,
                        host_id: r.get(2)?,
                        host_token: r.get(3)?,
                        expires_at: r.get(4)?,
                    })
                },
            )
            .optional()?;

        let Some(DevicePollRow {
            status,
            approved_by,
            host_id,
            host_token,
            expires_at,
        }) = row
        else {
            return Err(ApiError::not_found(
                "device_code_not_found",
                "device code not found",
            ));
        };

        if expires_at <= now_ms() {
            return Err(ApiError::gone("device_code_expired", "device code expired"));
        }

        if status != "approved" {
            return Ok((
                StatusCode::ACCEPTED,
                Json(json!({"status": "authorization_pending"})),
            ));
        }

        Ok((
            StatusCode::OK,
            Json(json!({
                "status": "approved",
                "host_id": host_id.unwrap_or_default(),
                "host_token": host_token.unwrap_or_default(),
                "org_id": org_id,
                "org_public_key": org_public_key,
                "user_id": approved_by.unwrap_or_default(),
            })),
        ))
    })
}
