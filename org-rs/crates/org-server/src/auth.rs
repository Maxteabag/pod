mod invites;
mod join_page;
mod runners;
use crate::members::Session;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use org_core::{
    constant_time_eq, devices, get_meta_conn, now_ms, people, random_token_hex, random_user_code,
    record_audit, renewal, set_meta_conn, sha256_hex, ApiError, AppState, DeviceKind, NewDevice,
    Role, SignedIn, UserProfile, HOST_TOKEN_TTL_MS, UNKNOWN_DEVICE,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/bootstrap", post(bootstrap))
        .merge(invites::router())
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
        };
        let device = device.sign_in(conn)?;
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

struct RefreshRow {
    user_id: Option<String>,
    device_id: Option<String>,
    revoked: i64,
    used: i64,
    expires_at: i64,
    /// It was exchanged, and what it was exchanged for was made with this and is not used yet.
    seed: Option<String>,
}

async fn refresh_token(
    State(state): State<AppState>,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<Value>, ApiError> {
    // Before the token is used up by a request that has to be sent again.
    let kind = DeviceKind::said(req.device_kind.as_deref())?;
    let token = req.refresh_token.trim();
    let token_hash = sha256_hex(token.as_bytes());
    let result = state.db.write(|conn| {
        let row: Option<RefreshRow> = conn
            .query_row(
                "SELECT user_id, device_id, revoked, used, expires_at, seed
                 FROM tokens WHERE token_hash = ?1 AND kind = 'refresh'",
                params![token_hash],
                |r| {
                    Ok(RefreshRow {
                        user_id: r.get(0)?,
                        device_id: r.get(1)?,
                        revoked: r.get(2)?,
                        used: r.get(3)?,
                        expires_at: r.get(4)?,
                        seed: r.get(5)?,
                    })
                },
            )
            .optional()?;

        let Some(RefreshRow {
            user_id,
            device_id,
            revoked,
            used,
            expires_at,
            seed,
        }) = row
        else {
            return Err(ApiError::unauthorized(
                "invalid_refresh_token",
                "refresh token not found",
            ));
        };

        let now = now_ms();
        let missed = seed.is_some();
        if used != 0 && !missed {
            // Replay detected: revoke all tokens for this device.
            if let Some(ref dev_id) = device_id {
                conn.execute(
                    "UPDATE tokens SET revoked = 1 WHERE device_id = ?1",
                    params![dev_id],
                )?;
            }
            record_audit(
                conn,
                user_id.as_deref(),
                "auth.refresh_reuse",
                device_id.as_deref().unwrap_or("unknown"),
                "denied",
                &json!({"reason": "refresh_token_reuse"}),
            )?;
            // Commit the denial audit and any replay revocations.
            return Ok(None);
        }
        let over = || {
            let message = "refresh token is revoked or expired";
            ApiError::unauthorized("refresh_token_revoked", message)
        };
        if (revoked != 0 && !missed) || expires_at <= now {
            return Err(over());
        }

        let uid = user_id
            .ok_or_else(|| ApiError::unauthorized("invalid_refresh_token", "missing user"))?;
        let dev_id = device_id
            .ok_or_else(|| ApiError::unauthorized("invalid_refresh_token", "missing device"))?;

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

        let dev_revoked: Option<i64> = conn
            .query_row(
                "SELECT revoked FROM devices WHERE id = ?1 AND user_id = ?2",
                params![dev_id, uid],
                |r| r.get(0),
            )
            .optional()?;
        if dev_revoked != Some(0) {
            return Err(over());
        }

        let tokens = match seed {
            Some(seed) => renewal::once_more(conn, token, &seed)?.ok_or_else(over)?,
            None => renewal::exchange(conn, token, &uid, &dev_id)?,
        };
        devices::declare(conn, &dev_id, kind)?;
        record_audit(
            conn,
            Some(&uid),
            "auth.refresh",
            &dev_id,
            "success",
            &json!({"again": missed}),
        )?;

        Ok(Some(SignedIn::with(conn, dev_id, tokens)?.answer()))
    })?;

    result.map(Json).ok_or_else(|| {
        ApiError::unauthorized("refresh_token_reused", "refresh token was already used")
    })
}

async fn revoke_device(
    State(state): State<AppState>,
    session: Session,
    Path(device_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let hosts = state.db.write(|conn| {
        let principal = session.human(conn)?;
        let owner_user_id: Option<String> = conn
            .query_row(
                "SELECT user_id FROM devices WHERE id = ?1",
                params![device_id],
                |r| r.get(0),
            )
            .optional()?;

        let Some(owner_user_id) = owner_user_id else {
            return Err(ApiError::not_found("device_not_found", "device not found"));
        };

        let (target_role, _) = crate::members::account(conn, &owner_user_id)?;
        crate::members::protect_owner(&principal, &target_role)?;
        if owner_user_id != principal.user_id && !principal.is_org_admin() {
            return Err(ApiError::forbidden(
                "forbidden",
                "cannot revoke another user's device",
            ));
        }

        conn.execute(
            "UPDATE devices SET revoked = 1 WHERE id = ?1",
            params![device_id],
        )?;
        conn.execute(
            "UPDATE tokens SET revoked = 1 WHERE device_id = ?1",
            params![device_id],
        )?;
        // Whoever held the device could approve a Host with it, and that Host would keep the
        // member's access for a year.
        let hosts = conn
            .prepare(
                "SELECT host_id FROM tokens WHERE kind = 'host' AND revoked = 0 AND user_id = ?1
                 AND approved_by_device_id IN (?2, ?3) ORDER BY host_id",
            )?
            .query_map(params![owner_user_id, device_id, UNKNOWN_DEVICE], |r| {
                r.get(0)
            })?
            .collect::<Result<Vec<String>, _>>()?;
        conn.execute(
            "UPDATE tokens SET revoked = 1 WHERE kind = 'host' AND revoked = 0 AND user_id = ?1
             AND approved_by_device_id IN (?2, ?3)",
            params![owner_user_id, device_id, UNKNOWN_DEVICE],
        )?;

        record_audit(
            conn,
            Some(&principal.user_id),
            "auth.device_revoke",
            &device_id,
            "success",
            &json!({"target_user_id": owner_user_id, "revoked_host_ids": hosts}),
        )?;
        Ok(hosts)
    })?;

    Ok(Json(json!({"ok": true, "revoked_host_ids": hosts})))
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

async fn device_approve(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<DeviceApproveRequest>,
) -> Result<Json<Value>, ApiError> {
    let normalized_code = req.user_code.trim().to_uppercase();

    let host_id = state.db.write(|conn| {
        let principal = session.human(conn)?;
        if principal.is_external_guest() {
            return Err(ApiError::forbidden(
                "forbidden",
                "external guests cannot approve pod-host devices",
            ));
        }
        forget_expired_device_codes(conn, now_ms())?;

        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT device_code, status, expires_at FROM device_auth_sessions WHERE user_code = ?1",
                params![normalized_code],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((device_code, status, expires_at)) = row else {
            return Err(ApiError::not_found(
                "user_code_not_found",
                "device authorization code not found",
            ));
        };

        let now = now_ms();
        if expires_at <= now {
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
            params![principal.user_id, host_id, host_token, device_code],
        )?;

        record_audit(
            conn,
            Some(&principal.user_id),
            "auth.device_approve",
            &host_id,
            "success",
            &json!({"user_code": normalized_code}),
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
