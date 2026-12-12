//! Member-scoped durable ingress. Only a Host receipt is delivery.
mod worker;
pub(super) use worker::run;

use super::{denied, target, Target};
use crate::members::Session;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::{now_ms, random_token_hex, sha256_hex, ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

const WARM_MS: i64 = 30_000;
// Independent of the coalesced activation. Leave room for simultaneous
// reconnects from multiple devices. A real send never consumes this budget.
const INTENT_BURST: i64 = 30;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/hosts/me/wake-intent", post(intent))
        .route("/v1/hosts/me/buffered-sends", post(accept))
        .route("/v1/hosts/me/buffered-sends/{id}", get(status))
        .layer(DefaultBodyLimit::max(1024 * 1024))
}

// Match the directory's personal selection order. Group, default, runner and
// administrator-on-behalf-of assignments cannot use an owner's credential.
fn personal(c: &Connection, state: &AppState, member: &str, id: &str) -> Result<Target, ApiError> {
    let host = target(c, state, id, None)?;
    if host.user != member
        || !c.query_row(
            "SELECT ?1=(SELECT id FROM managed_hosts WHERE org_id=?2 AND user_id=?3 AND disabled=0
           ORDER BY updated_at_ms DESC,created_at_ms DESC,rowid ASC LIMIT 1)
         AND NOT EXISTS(SELECT 1 FROM managed_hosts WHERE id!=?1 AND disabled=0 AND host_url=?5)
         AND NOT EXISTS(SELECT 1 FROM host_jobs WHERE host_id=?1 AND
           (org_id!=?2 OR user_id!=?3 OR phase!='ready' OR org_hash IS NOT ?4))",
            params![id, state.org_id, member, host.token_hash, host.origin],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(denied());
    }
    Ok(host)
}

/// Static deployments have no job at the provisioner. Only an explicitly
/// enabled, separately enrolled, dedicated origin can activate by ingress.
fn manual_ingress(c: &Connection, state: &AppState, id: &str) -> Result<bool, ApiError> {
    Ok(state.host_hooks.manual_ingress
        && c.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM host_jobs WHERE host_id=?1)",
            [id],
            |row| row.get::<_, bool>(0),
        )?)
}

pub(crate) fn advertised(
    c: &Connection,
    state: &AppState,
    member: &str,
    id: &str,
) -> Result<bool, ApiError> {
    if state.host_hooks.wake.is_none() && !manual_ingress(c, state, id)? {
        return Ok(false);
    }
    match personal(c, state, member, id) {
        Ok(_) => Ok(true),
        Err(err) if err.status.is_server_error() => Err(err),
        Err(_) => Ok(false),
    }
}

fn active(c: &Connection, member: &str, actor: &str) -> Result<bool, ApiError> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM tokens t JOIN devices d ON d.id=t.device_id
      WHERE t.token_hash=?1 AND t.user_id=?2 AND t.kind='access' AND t.host_id IS NULL
        AND t.revoked=0 AND t.expires_at>?3 AND d.revoked=0 AND d.user_id=t.user_id)",
        params![actor, member, now_ms()],
        |r| r.get(0),
    )?)
}

fn authorize(
    c: &Connection,
    state: &AppState,
    session: &Session,
    id: &str,
) -> Result<Target, ApiError> {
    let who = session.human(c)?;
    if who.is_external_guest() || !active(c, &who.user_id, &session.fingerprint())? {
        return Err(denied());
    }
    personal(c, state, &who.user_id, id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    host_id: String,
}

// A second intent never extends the window, restarts a probe, or steals a
// lease. A send reactivates an idle worker even during the warm window.
fn schedule(c: &Connection, host: &Target, actor: &str, send: bool) -> Result<Value, ApiError> {
    let now = now_ms();
    c.execute(
        "INSERT INTO edge_wakes(host,member,binding,actor,started,due)
        VALUES(?1,?2,?3,?4,?5,?5)
        ON CONFLICT(host) DO UPDATE SET member=excluded.member,binding=excluded.binding,
          actor=excluded.actor,started=?5,due=?5,ready=NULL,hooked=0,lease=NULL,attempts=0
        WHERE due IS NULL AND coalesce(ready,started)<=?6",
        params![
            host.id,
            host.user,
            host.token_hash,
            actor,
            now,
            now - WARM_MS
        ],
    )?;
    let (start, ready, due, requests): (i64, Option<i64>, Option<i64>, u32) = c
        .query_row(
            "SELECT started,ready,due,attempts FROM edge_wakes WHERE host=?1 AND member=?2 AND binding=?3",
            params![host.id, host.user, host.token_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(denied)?;
    if send && due.is_none() {
        c.execute(
            "UPDATE edge_wakes SET due=?2,actor=?3 WHERE host=?1",
            params![host.id, now, actor],
        )?;
    } else if !send
        && ((due.is_none() && ready.is_none() && requests > 0)
            || c.execute(
                "UPDATE edge_wakes SET
             intents=CASE WHEN window_start<=?2 THEN 1 ELSE intents+1 END,
             window_start=CASE WHEN window_start<=?2 THEN ?3 ELSE window_start END
           WHERE host=?1 AND (window_start<=?2 OR intents<?4)",
                params![host.id, now - WARM_MS, now, INTENT_BURST],
            )? == 0)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "wake_backoff",
            "Please retry shortly",
        ));
    }
    let status = match ready {
        Some(_) if due.is_some() => "ready",
        Some(_) => "warm",
        None => "waking",
    };
    Ok(json!({"status":status,"elapsed_ms":(ready.unwrap_or(now)-start).max(0),"host_id":host.id}))
}

async fn intent(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<Intent>,
) -> Result<Json<Value>, ApiError> {
    let result = state.db.write(|c| {
        let host = authorize(c, &state, &session, &req.host_id)?;
        schedule(c, &host, &session.fingerprint(), false)
    })?;
    state.edge_work.notify_one();
    Ok(Json(result))
}

fn invalid() -> ApiError {
    ApiError::bad_request(
        "invalid_send",
        "Expected a scoped chat send with a stable client message ID",
    )
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    v[key]
        .as_str()
        .filter(|s| {
            !s.is_empty() && s.len() <= 256 && s.trim() == *s && !s.chars().any(char::is_control)
        })
        .ok_or_else(invalid)
}

fn receipt(c: &Connection, state: &AppState, id: &str, member: &str) -> Result<Value, ApiError> {
    let (status, reply, error): (String, Option<String>, Option<String>) = c.query_row(
        "SELECT status,receipt,error FROM edge_sends WHERE id=?1 AND member=?2",
        params![id, member],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut result = json!({"id":id,"status":status,"error":error});
    if let Some(reply) = reply {
        result["host_response"] = serde_json::from_str(&state.signing_key.open_secret(&reply)?)?;
    }
    Ok(result)
}

async fn accept(
    State(state): State<AppState>,
    session: Session,
    Json(mut body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let host_id = field(&body, "host_id")?.to_owned();
    let object = body.as_object_mut().ok_or_else(invalid)?;
    object.remove("host_id");
    // Do not turn an owner-authenticated /send into a general purpose proxy.
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "session"
                | "text"
                | "client_msg_id"
                | "trace_id"
                | "client"
                | "input_kind"
                | "while_busy"
                | "synthesize_audio"
                | "queue_if_busy"
                | "hands_free"
                | "force_session"
                | "orchestrator_fallback"
                | "unheard_audio_sessions"
                | "transcription_id"
        )
    }) || body["hands_free"] == true
        || body["orchestrator_fallback"] == true
    {
        // A routed voice command can deliberately change chat. It keeps
        // using the Host's existing routing endpoint and receipt semantics.
        return Err(invalid());
    }
    let chat = field(&body, "session")?;
    let key = field(&body, "client_msg_id")?;
    let text = body["text"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(invalid)?;
    // Scope even the retained deduplication fingerprint to this message.
    let digest = sha256_hex(json!([host_id, chat, key, text]).to_string().as_bytes());
    let actor = session.fingerprint();
    let response = state.db.write(|c| {
        let host = authorize(c, &state, &session, &host_id)?;
        let old: Option<(String, String, String)> = c
            .query_row(
                "SELECT id,digest,binding FROM edge_sends WHERE member=?1 AND host=?2 AND session=?3 AND client_msg_id=?4",
                params![host.user, host.id, chat, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((id, original, binding)) = old {
            if original != digest || binding != host.token_hash {
                return Err(ApiError::conflict("send_conflict", "That message ID is already in use"));
            }
            return receipt(c, &state, &id, &host.user);
        }
        let id = random_token_hex(16);
        let sealed = state.signing_key.seal_secret(&body.to_string())?;
        schedule(c, &host, &actor, true)?;
        c.execute(
            "INSERT INTO edge_sends(id,member,host,binding,actor,session,client_msg_id,digest,payload,created,status)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'buffered_at_edge')",
            params![id, host.user, host.id, host.token_hash, actor, chat, key, digest, sealed, now_ms()],
        )?;
        receipt(c, &state, &id, &host.user)
    })?;
    state.edge_work.notify_one();
    let code = if matches!(
        response["status"].as_str(),
        Some("buffered_at_edge" | "dispatched")
    ) {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((code, Json(response)))
}

async fn status(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    session.read(&state.db, |c, who| {
        let who = Session::require_device(who)?;
        if who.is_external_guest() || !active(c, &who.user_id, &session.fingerprint())? {
            return Err(denied());
        }
        let (host, binding): (String, String) = c
            .query_row(
                "SELECT host,binding FROM edge_sends WHERE id=?1 AND member=?2",
                params![id, who.user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| ApiError::not_found("send_not_found", "Unknown send"))?;
        if personal(c, &state, &who.user_id, &host)?.token_hash != binding {
            return Err(denied());
        }
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(receipt(c, &state, &id, &who.user_id)?),
        ))
    })
}
