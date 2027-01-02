mod identity;
mod jwt;
use crate::idp_groups;
use crate::members::Session;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use jwt::{verify_jwt_with_jwks, JwksDocument};
use org_core::act_cards::{self, address, since, whole};
use org_core::{
    bump_policy_revision_conn, constant_time_eq, get_meta_conn, load_user_groups, now_ms, people,
    random_token_hex, record_audit, resolve_and_pin_outbound_url, set_meta_conn, settings,
    validate_outbound_url, ApiError, AppState, DeviceKind, NewDevice, Principal, Role, UserProfile,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/auth/oidc/config",
            get(get_oidc_config).put(put_oidc_config),
        )
        .route("/v1/auth/oidc/start", post(oidc_start))
        .route("/v1/auth/oidc/callback", post(oidc_callback))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OidcConfig {
    pub enabled: bool,
    pub issuer_url: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub jwks_uri: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default = "default_group_claim")]
    pub group_claim: String,
    #[serde(default)]
    pub group_role_map: HashMap<String, String>,
}

fn default_group_claim() -> String {
    "groups".to_string()
}

fn load_oidc_config(state: &AppState) -> Result<Option<OidcConfig>, ApiError> {
    state.db.with_conn(load_oidc_config_conn)
}

fn load_oidc_config_conn(conn: &rusqlite::Connection) -> Result<Option<OidcConfig>, ApiError> {
    let raw = get_meta_conn(conn, "oidc_config")?;
    Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
}

fn check_owner(session: &Session, conn: &rusqlite::Connection) -> Result<Principal, ApiError> {
    let principal = session.admin(conn)?;
    if !principal.is_org_owner() {
        return Err(ApiError::forbidden(
            "forbidden",
            "only org_owner can configure OIDC",
        ));
    }
    Ok(principal)
}

/// What its owner is asked about it: whom it lets in, and as what. Whoever has the keys at one of these
/// addresses signs in as anybody, and the app there or the groups say who is an administrator. So all
/// of it is in there, with what it was until now.
fn question(cfg: &OidcConfig, before: Option<&OidcConfig>, org: &str) -> String {
    if !cfg.enabled {
        return format!("Let nobody sign in to {org} with an identity provider from now on?");
    }
    let before = before.filter(|before| before.enabled);
    let said = |of: &dyn Fn(&OidcConfig) -> String| since(of(cfg), before.map(of));
    let mut question = format!(
        "Let everybody in to {org} whom {} signs in for {}? They sign in at {}, {} says who they \
         are, and {} has the keys to that.",
        said(&|cfg| address(&cfg.issuer_url)),
        said(&|cfg| whole(&cfg.client_id)),
        said(&|cfg| address(&cfg.authorization_endpoint)),
        said(&|cfg| address(&cfg.token_endpoint)),
        said(&|cfg| address(&cfg.jwks_uri)),
    );
    let claim = said(&|cfg| whole(&cfg.group_claim));
    let maps = before.into_iter().chain([cfg]);
    let groups: BTreeSet<&String> = maps.flat_map(|cfg| cfg.group_role_map.keys()).collect();
    for group in groups {
        let role = said(&|cfg| {
            let role = mapped_role(std::slice::from_ref(group), &cfg.group_role_map);
            role.in_words().to_string()
        });
        let group = whole(group);
        question += &format!(" Whoever has {group} among their {claim} there is {role} here.");
    }
    question
}

async fn put_oidc_config(
    State(state): State<AppState>,
    session: Session,
    Json(cfg): Json<OidcConfig>,
) -> Result<Json<Value>, ApiError> {
    state.db.with_conn(|conn| check_owner(&session, conn))?;
    for (group_name, role_str) in &cfg.group_role_map {
        let Some(mapped) = Role::from_str_role(role_str) else {
            return Err(ApiError::bad_request(
                "invalid_role",
                format!("unsupported role '{role_str}' for group '{group_name}'"),
            ));
        };
        if mapped == Role::OrgOwner {
            return Err(ApiError::bad_request(
                "forbidden_role_mapping",
                "group_role_map cannot grant org_owner",
            ));
        }
    }
    if cfg.enabled || !cfg.token_endpoint.trim().is_empty() {
        validate_outbound_url(&cfg.token_endpoint, state.allow_loopback_outbound)?;
    }
    if cfg.enabled || !cfg.jwks_uri.trim().is_empty() {
        validate_outbound_url(&cfg.jwks_uri, state.allow_loopback_outbound)?;
    }
    if cfg.enabled || !cfg.authorization_endpoint.trim().is_empty() {
        validate_outbound_url(&cfg.authorization_endpoint, state.allow_loopback_outbound)?;
    }
    if cfg.enabled || !cfg.issuer_url.trim().is_empty() {
        validate_outbound_url(&cfg.issuer_url, state.allow_loopback_outbound)?;
    }
    let raw = serde_json::to_string(&cfg)?;
    state.db.write(|conn| {
        let principal = check_owner(&session, conn)?;
        // What nobody can read any more is replaced like nothing.
        let before = load_oidc_config_conn(conn).unwrap_or_default();
        let question = question(&cfg, before.as_ref(), &state.org_name);
        let without_secret = |cfg: &OidcConfig| {
            let client_secret = None;
            serde_json::to_value(OidcConfig { client_secret, ..cfg.clone() })
        };
        let mut about = without_secret(&cfg)?;
        about["previous"] = json!(before.as_ref().map(without_secret).transpose()?);
        act_cards::only_with_a_yes(conn, &principal, question, about)?;
        // Invalidate challenges started under the previous issuer or client.
        conn.execute("DELETE FROM oidc_states", [])?;
        set_meta_conn(conn, "oidc_config", &raw)?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "oidc.config_update",
            "oidc",
            "success",
            &principal.noting(json!({"enabled": cfg.enabled, "issuer_url": cfg.issuer_url, "client_id": cfg.client_id})),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({"ok": true})))
}

async fn get_oidc_config(
    State(state): State<AppState>,
    principal: Principal,
) -> Result<Json<Value>, ApiError> {
    if !principal.is_org_admin() {
        return Err(ApiError::forbidden(
            "forbidden",
            "only org_owner or org_admin can read OIDC config",
        ));
    }
    let Some(mut cfg) = load_oidc_config(&state)? else {
        return Ok(Json(json!({"enabled": false})));
    };
    if cfg.client_secret.is_some() {
        cfg.client_secret = Some("[REDACTED]".to_string());
    }
    Ok(Json(serde_json::to_value(cfg)?))
}

#[derive(Debug, Deserialize)]
struct OidcStartRequest {
    redirect_uri: String,
    code_challenge: String,
    #[serde(default = "default_challenge_method")]
    code_challenge_method: String,
    #[serde(default = "default_device_name")]
    device_name: String,
}

fn default_challenge_method() -> String {
    "S256".to_string()
}

fn default_device_name() -> String {
    "oidc-device".to_string()
}

pub(crate) fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn oidc_start(
    State(state): State<AppState>,
    Json(req): Json<OidcStartRequest>,
) -> Result<Json<Value>, ApiError> {
    let cfg = load_oidc_config(&state)?
        .filter(|c| c.enabled)
        .ok_or_else(|| ApiError::bad_request("oidc_not_enabled", "OIDC is not enabled"))?;

    if req.code_challenge_method != "S256" {
        return Err(ApiError::bad_request(
            "invalid_pkce_method",
            "only S256 PKCE code_challenge_method is supported",
        ));
    }
    for (field, text, most) in [
        ("redirect_uri", &req.redirect_uri, 2000),
        ("code_challenge", &req.code_challenge, 128),
        ("device_name", &req.device_name, 200),
    ] {
        crate::auth::short(field, text, most)?;
    }

    let state_param = random_token_hex(20);
    let now = now_ms();
    let expires_at = now + 10 * 60 * 1000;

    state.db.write(|conn| {
        identity::current(conn, &cfg)?;
        // Anyone may start a sign-in. Those never finished are not kept.
        conn.execute(
            "DELETE FROM oidc_states WHERE expires_at < ?1",
            [now - 60 * 60 * 1000],
        )?;
        conn.execute(
            "INSERT INTO oidc_states (state, redirect_uri, code_challenge, code_challenge_method, device_name, expires_at, used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![
                state_param,
                req.redirect_uri,
                req.code_challenge,
                req.code_challenge_method,
                req.device_name,
                expires_at
            ],
        )?;
        Ok(())
    })?;

    let sep = if cfg.authorization_endpoint.contains('?') {
        "&"
    } else {
        "?"
    };
    let authorization_url = format!(
        "{}{sep}response_type=code&client_id={}&redirect_uri={}&scope=openid%20profile%20email&state={}&code_challenge={}&code_challenge_method=S256",
        cfg.authorization_endpoint,
        percent_encode(&cfg.client_id),
        percent_encode(&req.redirect_uri),
        percent_encode(&state_param),
        percent_encode(&req.code_challenge),
    );

    Ok(Json(json!({
        "state": state_param,
        "authorization_url": authorization_url,
    })))
}

#[derive(Debug, Deserialize)]
struct OidcCallbackRequest {
    state: String,
    code: String,
    code_verifier: String,
    device_kind: Option<String>,
    transcription_text_version: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    id_token: String,
}

fn mapped_role(groups: &[String], mapping: &HashMap<String, String>) -> Role {
    // Member is the fallback only when there is no valid mapping. Starting
    // the precedence comparison at Member would silently upgrade guests.
    groups
        .iter()
        .filter_map(|name| mapping.get(name))
        .filter_map(|value| Role::from_str_role(value))
        .filter(|role| *role != Role::OrgOwner)
        .max_by_key(role_precedence)
        .unwrap_or(Role::Member)
}

fn role_precedence(role: &Role) -> u8 {
    match role {
        Role::ExternalGuest => 0,
        Role::Member => 1,
        Role::GroupAdmin => 2,
        Role::OrgAdmin => 3,
        Role::OrgOwner => 4,
    }
}

struct OidcStateRow {
    redirect_uri: String,
    code_challenge: String,
    device_name: String,
    expires_at: i64,
    used: i64,
}

async fn oidc_callback(
    State(state): State<AppState>,
    Json(req): Json<OidcCallbackRequest>,
) -> Result<Json<Value>, ApiError> {
    let kind = DeviceKind::said(req.device_kind.as_deref())?;
    let cfg = load_oidc_config(&state)?
        .filter(|c| c.enabled)
        .ok_or_else(|| ApiError::bad_request("oidc_not_enabled", "OIDC is not enabled"))?;

    let (redirect_uri, code_challenge, device_name) = state.db.write(|conn| {
        identity::current(conn, &cfg)?;
        let row: Option<OidcStateRow> = conn
            .query_row(
                "SELECT redirect_uri, code_challenge, device_name, expires_at, used
                 FROM oidc_states WHERE state = ?1",
                params![req.state],
                |r| {
                    Ok(OidcStateRow {
                        redirect_uri: r.get(0)?,
                        code_challenge: r.get(1)?,
                        device_name: r.get(2)?,
                        expires_at: r.get(3)?,
                        used: r.get(4)?,
                    })
                },
            )
            .optional()?;

        let Some(OidcStateRow {
            redirect_uri,
            code_challenge,
            device_name,
            expires_at,
            used,
        }) = row
        else {
            return Err(ApiError::unauthorized(
                "invalid_state",
                "unknown OIDC state",
            ));
        };
        if used != 0 || expires_at <= now_ms() {
            return Err(ApiError::unauthorized(
                "expired_state",
                "OIDC state is used or expired",
            ));
        }

        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(req.code_verifier.as_bytes()));
        if !constant_time_eq(computed.as_bytes(), code_challenge.as_bytes()) {
            return Err(ApiError::unauthorized(
                "pkce_verification_failed",
                "PKCE code_verifier does not match code_challenge",
            ));
        }

        conn.execute(
            "UPDATE oidc_states SET used = 1 WHERE state = ?1",
            params![req.state],
        )?;
        Ok((redirect_uri, code_challenge, device_name))
    })?;
    let _ = code_challenge;

    let mut form_params: Vec<(&str, String)> = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", req.code.clone()),
        ("redirect_uri", redirect_uri),
        ("client_id", cfg.client_id.clone()),
        ("code_verifier", req.code_verifier.clone()),
    ];
    if let Some(ref secret) = cfg.client_secret {
        form_params.push(("client_secret", secret.clone()));
    }

    let token_target =
        resolve_and_pin_outbound_url(&cfg.token_endpoint, state.allow_loopback_outbound).await?;
    let token_resp = token_target
        .client
        .post(token_target.url)
        .form(&form_params)
        .send()
        .await
        .map_err(|_| {
            ApiError::unauthorized(
                "oidc_token_exchange_failed",
                "failed to reach OIDC token endpoint",
            )
        })?;
    if token_resp.status().is_redirection() {
        return Err(ApiError::unauthorized(
            "oidc_redirect_blocked",
            "OIDC token endpoint attempted a redirect",
        ));
    }
    if !token_resp.status().is_success() {
        return Err(ApiError::unauthorized(
            "oidc_token_exchange_failed",
            "OIDC token endpoint rejected the exchange",
        ));
    }
    let token_body: TokenEndpointResponse = token_resp.json().await.map_err(|_| {
        ApiError::unauthorized(
            "oidc_token_parse_failed",
            "failed to parse OIDC token response",
        )
    })?;

    let jwks_target =
        resolve_and_pin_outbound_url(&cfg.jwks_uri, state.allow_loopback_outbound).await?;
    let jwks_resp = jwks_target
        .client
        .get(jwks_target.url)
        .send()
        .await
        .map_err(|_| {
            ApiError::unauthorized(
                "oidc_jwks_fetch_failed",
                "failed to reach OIDC JWKS endpoint",
            )
        })?;
    if jwks_resp.status().is_redirection() {
        return Err(ApiError::unauthorized(
            "oidc_redirect_blocked",
            "OIDC JWKS endpoint attempted a redirect",
        ));
    }
    if !jwks_resp.status().is_success() {
        return Err(ApiError::unauthorized(
            "oidc_jwks_fetch_failed",
            "OIDC JWKS endpoint returned an error",
        ));
    }
    let jwks: JwksDocument = jwks_resp.json().await.map_err(|_| {
        ApiError::unauthorized(
            "oidc_jwks_parse_failed",
            "failed to parse OIDC JWKS response",
        )
    })?;

    let claims =
        verify_jwt_with_jwks(&token_body.id_token, &jwks, &cfg.issuer_url, &cfg.client_id)?;

    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::unauthorized("missing_sub", "ID token missing sub claim"))?
        .to_string();
    let claimed_email = claims
        .get("email")
        .or_else(|| claims.get("preferred_username"))
        .or_else(|| claims.get("upn"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let email_verified = claims.get("email").and_then(Value::as_str).is_some()
        && claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    let email = claimed_email.unwrap_or_else(|| format!("{sub}@oidc.local"));
    let display_name = claims
        .get("name")
        .or_else(|| claims.get("display_name"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let display_name = people::given_name(display_name, &email);

    let raw_groups: Vec<String> = claims
        .get(&cfg.group_claim)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let assigned_role = mapped_role(&raw_groups, &cfg.group_role_map);

    let result = state.db.write(|conn| {
        let now = now_ms();
        // Do not issue a device after a concurrent account or identity change.
        let collision: bool = conn.query_row(
            "SELECT (SELECT count(*) FROM users WHERE external_id = ?1) > 1
             OR (SELECT count(*) FROM users WHERE email = ?2 COLLATE NOCASE) > 1
             OR (?3 AND EXISTS(SELECT 1 FROM users a JOIN users b ON a.id != b.id
                 WHERE a.external_id = ?1 AND b.email = ?2 COLLATE NOCASE))",
            params![sub, email, email_verified], |r| r.get(0),
        )?;
        if collision {
            return Err(ApiError::conflict("ambiguous_account", "ambiguous login identity"));
        }
        type UserRow = (String, String, String, i64, Option<String>);
        let by_sub: Option<UserRow> = conn
            .query_row(
                "SELECT id, email, role, active, external_id FROM users WHERE external_id = ?1 LIMIT 1",
                params![sub],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        let (user_id, final_email, final_role, newcomer) = if let Some((
            uid,
            existing_email,
            existing_role_str,
            active,
            _,
        )) = by_sub
        {
            if active == 0 {
                record_audit(
                    conn,
                    Some(&uid),
                    "oidc.login",
                    &uid,
                    "denied",
                    &json!({"reason": "user_inactive"}),
                )?;
                return Ok(Err(ApiError::unauthorized(
                    "user_inactive",
                    "user account is deactivated",
                )));
            }
            let final_role = match existing_role_str.as_str() {
                "org_owner" => Role::OrgOwner,
                "external_guest" => Role::ExternalGuest,
                _ => assigned_role.clone(),
            };
            let next_email = if email_verified {
                email.clone()
            } else {
                existing_email
            };
            conn.execute(
                "UPDATE users SET email = ?1, role = ?2 WHERE id = ?3",
                params![next_email, final_role.as_str(), uid],
            )?;
            // A directory may have made the account, and this is the first to use it.
            let newcomer = !conn
                .prepare_cached("SELECT 1 FROM devices WHERE user_id = ?1")?
                .exists([&uid])?;
            (uid, next_email, final_role, newcomer)
        } else {
            let by_email: Option<UserRow> = conn
                .query_row(
                    "SELECT id, email, role, active, external_id FROM users WHERE LOWER(email) = LOWER(?1) LIMIT 1",
                    params![email],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;

            if let Some((uid, existing_email, existing_role_str, active, existing_external_id)) =
                by_email
            {
                if active == 0 {
                    record_audit(
                        conn,
                        Some(&uid),
                        "oidc.login",
                        &uid,
                        "denied",
                        &json!({"reason": "user_inactive"}),
                    )?;
                    return Ok(Err(ApiError::unauthorized(
                        "user_inactive",
                        "user account is deactivated",
                    )));
                }
                if !email_verified {
                    record_audit(
                        conn,
                        Some(&uid),
                        "oidc.login",
                        &uid,
                        "denied",
                        &json!({"reason": "email_not_verified"}),
                    )?;
                    return Ok(Err(ApiError::unauthorized(
                        "email_not_verified",
                        "verified email claim is required to link an existing account",
                    )));
                }
                if existing_external_id
                    .as_deref()
                    .is_some_and(|bound| !bound.is_empty() && bound != sub)
                {
                    record_audit(
                        conn,
                        Some(&uid),
                        "oidc.login",
                        &uid,
                        "denied",
                        &json!({"reason": "external_id_mismatch"}),
                    )?;
                    return Ok(Err(ApiError::unauthorized(
                        "external_id_mismatch",
                        "account is already linked to a different OIDC subject",
                    )));
                }
                let final_role = match existing_role_str.as_str() {
                    "org_owner" => Role::OrgOwner,
                    "external_guest" => Role::ExternalGuest,
                    _ => assigned_role.clone(),
                };
                conn.execute(
                    "UPDATE users SET role = ?1, external_id = ?2 WHERE id = ?3",
                    params![final_role.as_str(), sub, uid],
                )?;
                (uid, existing_email, final_role, false)
            } else {
                let uid = format!("usr_{}", uuid::Uuid::new_v4().simple());
                conn.execute(
                    "INSERT INTO users (id, email, display_name, role, active, external_id, created_at)
                     VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)",
                    params![uid, email, display_name, assigned_role.as_str(), sub, now],
                )?;
                (uid, email.clone(), assigned_role.clone(), true)
            }
        };
        let display_name = people::rename(conn, &user_id, &display_name)?;

        let by_login = identity::bind(conn, &cfg, &req.state, &user_id, newcomer)?;
        let by_choice = settings::new_device_reads_from(conn, &user_id)?;
        let private_from_ms = by_login.into_iter().chain(by_choice).min();

        // Synchronize group memberships from IdP group_claim (never for external_guest).
        if final_role == Role::ExternalGuest {
            crate::members::update_memberships(conn, &state, &user_id, &final_role)?;
        } else {
            // Preserve grants attached to memberships that did not change.
            let mut retained = Vec::new();
            conn.execute(
                "UPDATE group_members SET is_group_admin=0 WHERE user_id=?1", [&user_id],
            )?;
            for raw_g in &raw_groups {
                let group_id = idp_groups::find_or_create(conn, raw_g, now)?;
                let is_group_admin = i64::from(
                    cfg.group_role_map
                        .get(raw_g)
                        .map(|r| r == "group_admin")
                        .unwrap_or(false),
                );
                conn.execute(
                    "INSERT INTO group_members (group_id, user_id, is_group_admin)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(group_id, user_id) DO UPDATE SET is_group_admin = MAX(is_group_admin, excluded.is_group_admin)",
                    params![group_id, user_id, is_group_admin],
                )?;
                retained.push(group_id);
            }
            conn.execute(
                "DELETE FROM group_members WHERE user_id=?1 AND group_id NOT IN (SELECT value FROM json_each(?2))",
                params![user_id,serde_json::to_string(&retained)?],
            )?;
            bump_policy_revision_conn(conn)?;
        }

        let device = NewDevice {
            user_id: &user_id,
            name: &device_name,
            public_key: None,
            kind,
            private_from_ms,
            by_login: true,
            let_in_by: None,
        };
        let device = device.sign_in(conn)?;
        let shown = req.transcription_text_version.as_ref();
        org_calls::joined(conn, &state, &user_id, kind, shown)?;
        let (groups, admin_groups) = load_user_groups(conn, &user_id)?;

        record_audit(
            conn,
            Some(&user_id),
            "oidc.login",
            &user_id,
            "success",
            &json!({"device_id": device.device_id, "groups": groups, "role": final_role.as_str()}),
        )?;

        let user = UserProfile {
            id: user_id,
            email: final_email,
            display_name,
            role: final_role,
            active: true,
            groups,
            admin_groups,
        };

        Ok(Ok(crate::auth::signed_in(&user, device)))
    })??;

    if result["user"]["role"] == "external_guest" {
        if let Some(id) = result["user"]["id"].as_str() {
            crate::managed_hosts::retire::flush(&state, id).await?;
        }
    }
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_mapping_is_not_overridden_by_the_default_member_role() {
        let mapping = HashMap::from([
            ("team".into(), "group_admin".into()),
            ("guests".into(), "external_guest".into()),
            ("invalid".into(), "org_owner".into()),
        ]);
        assert_eq!(
            mapped_role(&["guests".into(), "invalid".into()], &mapping),
            Role::ExternalGuest
        );
        assert_eq!(
            mapped_role(&["team".into(), "guests".into()], &mapping),
            Role::GroupAdmin
        );
        assert_eq!(mapped_role(&["invalid".into()], &mapping), Role::Member);
    }
}
