//! A device of a member lets in their next one, without an administrator. It shows a code. The new
//! device asks with that and is given a number, and the member says on the first one whether both
//! show the same. Until they do, whoever has the code has nothing.
use super::short;
use crate::members::Session;
use crate::oidc::percent_encode;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::events::record_me_updated;
use org_core::renewal::{self, Renewal};
use org_core::settings::DECIDE;
use org_core::{
    acts, devices, load_user_groups, now_ms, people, random_token_hex, random_two_digits,
    random_user_code, record_audit, settings, sha256_hex, ApiError, AppState, DeviceKind,
    NewDevice, Principal, Role, SignedIn, UserProfile,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

/// For how long a code is good. A new device that was let in has as long to come for its tokens.
const TTL_MS: i64 = 5 * 60 * 1000;
/// For how long after that it is still told what became of it.
const TOLD_MS: i64 = 60 * 60 * 1000;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/devices/codes", post(show))
        .route("/v1/me/devices/codes/{id}", get(look))
        .route("/v1/me/devices/codes/{id}/answer", post(answer))
        .route("/v1/auth/device/join", post(ask))
        .route("/v1/auth/device/join/poll", post(poll))
}

/// The device that asks with a code.
struct Asking {
    name: String,
    kind: DeviceKind,
    number: String,
    wait_hash: String,
}

struct Code {
    id: String,
    user_id: String,
    shown_by: String,
    expires_at: i64,
    asking: Option<Asking>,
    /// What the member said to it.
    let_in: Option<bool>,
    /// Its time has run out, or the device that shows it was signed out.
    is_over: bool,
}

impl Code {
    /// The one that has this in the column `by`.
    fn load(conn: &Connection, by: &str, value: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!(
            "SELECT c.id, c.user_id, c.shown_by, c.expires_at, c.let_in,
                    c.expires_at <= ?2 OR d.revoked != 0 OR u.active = 0,
                    c.device_name, c.device_kind, c.number, c.wait_hash
             FROM device_codes c JOIN devices d ON d.id = c.shown_by
             JOIN users u ON u.id = c.user_id WHERE c.{by} = ?1"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let found = stmt.query_row(params![value, now_ms()], |row| {
            let asking = match row.get::<_, Option<String>>(6)? {
                Some(name) => Some(Asking {
                    name,
                    kind: DeviceKind::from_column(&row.get::<_, String>(7)?),
                    number: row.get(8)?,
                    wait_hash: row.get(9)?,
                }),
                None => None,
            };
            Ok(Self {
                id: row.get(0)?,
                user_id: row.get(1)?,
                shown_by: row.get(2)?,
                expires_at: row.get(3)?,
                let_in: row.get(4)?,
                is_over: row.get(5)?,
                asking,
            })
        });
        Ok(found.optional()?)
    }

    /// One that this very device shows. Nobody else is told of it.
    fn of(conn: &Connection, who: &Principal, id: &str) -> Result<Self, ApiError> {
        let found = Self::load(conn, "id", id)?;
        let own = found.filter(|code| who.device_id.as_ref() == Some(&code.shown_by));
        own.ok_or_else(not_found)
    }

    fn described(&self) -> Value {
        let status = match (self.let_in, &self.asking) {
            (Some(true), _) => "let_in",
            (Some(false), _) => "refused",
            (None, _) if self.is_over => "ended",
            (None, Some(_)) => "asking",
            (None, None) => "open",
        };
        json!({
            "status": status,
            "device_name": self.asking.as_ref().map(|asking| &asking.name),
            "number": self.asking.as_ref().map(|asking| &asking.number),
        })
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("code_not_found", "there is no such code")
}

fn expired() -> ApiError {
    ApiError::gone("code_expired", "this code is over")
}

/// What a code is known by. Whoever types one may leave out the dash and use small letters.
fn hashed(code: &str) -> String {
    let typed = code.chars().filter(char::is_ascii_alphanumeric);
    sha256_hex(typed.collect::<String>().to_ascii_uppercase().as_bytes())
}

/// Whether the organization leaves it to its members to let in a device.
pub(super) fn require_leave(conn: &Connection) -> Result<(), ApiError> {
    if devices::are_let_in_by_members(conn)? {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "org_policy_forbids",
        "the organization has an administrator let in each device",
    ))
}

async fn show(
    State(state): State<AppState>,
    session: Session,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id = format!("dvc_{}", uuid::Uuid::new_v4().simple());
    let code = random_user_code();
    state.db.write(|conn| {
        // A computer that is signed in as the member lets in nobody: agents work there, and what
        // it let in would be the person. In the app an agent does it if they say so.
        let who = session.person(conn)?;
        acts::only_if_asked(conn, &who, &DECIDE)?;
        require_leave(conn)?;
        let now = now_ms();
        conn.execute(
            "DELETE FROM device_codes WHERE expires_at < ?1",
            [now - TOLD_MS],
        )?;
        // Nobody thinks any more of the one that it showed before.
        conn.execute(
            "UPDATE device_codes SET expires_at = ?2
             WHERE shown_by = ?1 AND let_in IS NULL AND expires_at > ?2",
            params![who.device_id, now],
        )?;
        conn.execute(
            "INSERT INTO device_codes (id, code_hash, user_id, shown_by, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, hashed(&code), who.user_id, who.device_id, now + TTL_MS],
        )?;
        record_audit(
            conn,
            Some(&who.user_id),
            "member.device_code",
            &id,
            "success",
            &who.noting(json!({"device_id": who.device_id})),
        )
    })?;
    let mut url = format!("pod://org-device?org_id={}&code={code}", state.org_id);
    if let Some(server) = &state.public_url {
        url += &format!("&url={}", percent_encode(server));
    }
    let shown = json!({"code_id": id, "code": code, "url": url, "expires_in": TTL_MS / 1000});
    Ok((StatusCode::CREATED, Json(shown)))
}

async fn look(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let code = session.read(&state.db, |conn, who| Code::of(conn, &who, &id))?;
    Ok(Json(code.described()))
}

/// Somebody is asked about the device by this name, which whoever holds it chose.
pub(super) fn check_name(device: &str) -> Result<(), ApiError> {
    if device.trim().is_empty() || device.contains(people::is_hidden) {
        let message = "device_name has 1 to 200 visible characters";
        return Err(ApiError::bad_request("invalid_device_name", message));
    }
    short("device_name", device, 200)
}

#[derive(Deserialize)]
struct AskRequest {
    code: String,
    device_name: String,
    device_kind: Option<String>,
}

async fn ask(
    State(state): State<AppState>,
    Json(req): Json<AskRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let kind = DeviceKind::said(req.device_kind.as_deref())?;
    check_name(&req.device_name)?;
    let number = random_two_digits();
    // It is the first refresh token of the device, once that is let in.
    let wait_token = format!("pod_rt_{}", random_token_hex(32));
    let expires_in = state.db.write(|conn| {
        let code = Code::load(conn, "code_hash", &hashed(&req.code))?.ok_or_else(not_found)?;
        if code.is_over {
            return Err(expired());
        }
        if code.asking.is_some() {
            return Err(ApiError::conflict(
                "code_used",
                "another device has asked with this code",
            ));
        }
        conn.execute(
            "UPDATE device_codes SET device_name = ?2, device_kind = ?3, number = ?4, wait_hash = ?5
             WHERE id = ?1",
            params![
                code.id,
                req.device_name,
                kind.as_str(),
                number,
                sha256_hex(wait_token.as_bytes())
            ],
        )?;
        record_me_updated(conn, &state.org_id, &code.user_id, "devices")?;
        Ok((code.expires_at - now_ms()) / 1000)
    })?;
    state.org_events.send_replace(());
    let waits = json!({
        "wait_token": wait_token,
        "number": number,
        "expires_in": expires_in,
        "interval": 2,
    });
    Ok((StatusCode::ACCEPTED, Json(waits)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    let_in: bool,
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(said): Json<Answer>,
) -> Result<Json<Value>, ApiError> {
    let code = state.db.write(|conn| {
        let who = session.person(conn)?;
        if said.let_in {
            acts::only_if_asked(conn, &who, &DECIDE)?;
        }
        let mut code = Code::of(conn, &who, &id)?;
        let asking = match (code.let_in, &code.asking) {
            (Some(before), _) if before == said.let_in => return Ok(code),
            (Some(_), _) => {
                let message = "another answer was given before";
                return Err(ApiError::conflict("code_answered", message));
            }
            (None, _) if code.is_over => return Err(expired()),
            (None, None) => {
                let message = "no device has asked with this code yet";
                return Err(ApiError::conflict("code_not_taken", message));
            }
            (None, Some(asking)) => asking,
        };
        let (resource, outcome) = if said.let_in {
            (let_in(conn, &who, asking)?, "success")
        } else {
            (code.id.clone(), "denied")
        };
        conn.execute(
            "UPDATE device_codes SET let_in = ?2 WHERE id = ?1",
            params![code.id, said.let_in],
        )?;
        record_audit(
            conn,
            Some(&who.user_id),
            "member.device_let_in",
            &resource,
            outcome,
            &who.noting(json!({"let_in_by": who.device_id})),
        )?;
        code.let_in = Some(said.let_in);
        Ok(code)
    })?;
    state.org_events.send_replace(());
    Ok(Json(code.described()))
}

/// Puts the new device among those of the member. It comes for its tokens by itself.
fn let_in(conn: &Connection, by: &Principal, asking: &Asking) -> Result<String, ApiError> {
    require_leave(conn)?;
    // It reads what this one reads, or more where the member has opened to new devices.
    let opened = settings::new_device_reads_from(conn, &by.user_id)?;
    let device = NewDevice {
        user_id: &by.user_id,
        name: &asking.name,
        public_key: None,
        kind: asking.kind,
        private_from_ms: by.private_from_ms.into_iter().chain(opened).min(),
        by_login: false,
        let_in_by: by.device_id.as_deref(),
    };
    let id = device.add(conn)?;
    let until = now_ms() + TTL_MS;
    renewal::begin_with(conn, &asking.wait_hash, &by.user_id, &id, until)?;
    Ok(id)
}

#[derive(Deserialize)]
struct PollRequest {
    wait_token: String,
}

async fn poll(
    State(state): State<AppState>,
    Json(req): Json<PollRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let hash = sha256_hex(req.wait_token.trim().as_bytes());
    state.db.write(|conn| {
        let code = Code::load(conn, "wait_hash", &hash)?.ok_or_else(not_found)?;
        match code.let_in {
            Some(true) => Ok((StatusCode::OK, Json(come_in(conn, &code, &hash)?))),
            Some(false) => Err(ApiError::gone(
                "device_refused",
                "the member did not let this device in",
            )),
            None if code.is_over => Err(expired()),
            None => Ok((StatusCode::ACCEPTED, Json(json!({"status": "waiting"})))),
        }
    })
}

/// The first tokens of a device that was let in, and others as long as it has used none of them.
fn come_in(conn: &Connection, code: &Code, hash: &str) -> Result<Value, ApiError> {
    let shown = renewal::shown(conn, hash)?.ok_or_else(expired)?;
    let device = shown.device_id.clone().ok_or_else(expired)?;
    let Renewal::Tokens(tokens, again) = renewal::renew(conn, &shown, &code.user_id, &device)?
    else {
        return Err(expired());
    };
    record_audit(
        conn,
        Some(&code.user_id),
        "auth.device_join",
        &device,
        "success",
        &json!({"again": again}),
    )?;
    let user = profile(conn, &code.user_id)?;
    Ok(super::signed_in(
        &user,
        SignedIn::with(conn, device, tokens)?,
    ))
}

fn profile(conn: &Connection, id: &str) -> Result<UserProfile, ApiError> {
    let (email, display_name, role): (String, String, String) = conn.query_row(
        "SELECT email, display_name, role FROM users WHERE id = ?1",
        [id],
        |row| row.try_into(),
    )?;
    let (groups, admin_groups) = load_user_groups(conn, id)?;
    Ok(UserProfile {
        id: id.to_string(),
        email,
        display_name,
        role: Role::from_str_role(&role)
            .ok_or_else(|| ApiError::internal("unknown account role"))?,
        active: true,
        groups,
        admin_groups,
    })
}
