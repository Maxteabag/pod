//! Authenticated WebRTC signalling. The HTTP client supplies a carrier for
//! the same Oracle conversation task as the audio WebSocket.
use super::*;
use axum::{Json, extract::DefaultBodyLimit, routing::post};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::oneshot;

use crate::edge::ApiError;
type Answered = Result<Json<Value>, ApiError>;

mod attempts;
pub(in crate::oracle) mod provider;
use attempts::Attempt;
pub(super) use attempts::Attempts;
use provider::{Provider, h264, opaque_id, valid_sdp};

type Refusal = (StatusCode, &'static str);
const UNAVAILABLE: Refusal = (
    StatusCode::BAD_GATEWAY,
    "Oracle Live WebRTC upstream unavailable",
);
const STALE: Refusal = (StatusCode::GONE, "Oracle call is no longer available");
const MODEL: &str = "gpt-live-1.2";
type Start = Result<Value, Refusal>;

fn error((status, why): Refusal) -> ApiError {
    ApiError::new(status, why)
}

/// WebRTC uses the personal GPT-Live account selected for the Oracle.
pub(in crate::oracle) fn selected(choice: &Value) -> bool {
    choice["selected"] == "openai"
        && choice["provider"] == "openai"
        && choice["openai"]["model"] == MODEL
}

pub(in crate::oracle) fn capability_fields(profile: &mut Value, available: bool) {
    profile["webrtc"] = json!(available);
    profile["video"] = json!(available);
    profile["transport"] = json!(if available {
        "webrtc"
    } else {
        "clarp-websocket-proxy"
    });
    profile["mode"] = json!("api");
}

async fn capability(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
) -> Answered {
    owner(&principal)?;
    use crate::oracle::port::OracleControlPort;
    Ok(Json(app.status_payload().await["v2"].clone()))
}

fn owner(principal: &Principal) -> Result<String, ApiError> {
    if matches!(principal, Principal::Tools) {
        return Err(error((
            StatusCode::FORBIDDEN,
            "Oracle WebRTC requires full-device authentication",
        )));
    }
    caller(principal)
}

#[derive(Deserialize)]
struct Offer {
    attempt_id: String,
    sdp: String,
    mode: String,
    #[serde(default)]
    oracle_session: String,
    thread_id: Option<String>,
    #[serde(default)]
    new_conversation: bool,
    delegation_strategy: Option<String>,
    podcast: Option<Value>,
}

impl Offer {
    fn query(&self) -> Vec<(String, String)> {
        let mut query = vec![("oracle_session".to_owned(), self.oracle_session.clone())];
        if let Some(strategy) = &self.delegation_strategy {
            query.push(("delegation_strategy".into(), strategy.clone()));
        }
        if self.new_conversation {
            query.push(("new_conversation".into(), "1".into()));
        } else if let Some(thread) = &self.thread_id {
            query.push(("thread_id".into(), thread.clone()));
        }
        query
    }
}

async fn create(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Answered {
    let owner = owner(&principal)?;
    let fingerprint = Sha256::digest(python::canonical(&raw)).into();
    let offer: Offer = serde_json::from_value(raw)
        .map_err(|_| error((StatusCode::BAD_REQUEST, "Invalid Oracle WebRTC request")))?;
    if !opaque_id(&offer.attempt_id) || !valid_sdp(&offer.sdp) {
        return Err(error((
            StatusCode::BAD_REQUEST,
            "Invalid Oracle attempt ID or SDP offer",
        )));
    }
    let attempts = &app.oracle.calls.webrtc;
    let (attempt, started) = attempts
        .reserve(&owner, &offer.attempt_id, fingerprint)
        .map_err(error)?;
    if !started {
        return attempt.start_result().map(Json).map_err(error);
    }
    // An HTTP disconnect during a paid create must not cancel attachment
    // or prevent the call from being reaped.
    let (reply, waiting) = oneshot::channel();
    tokio::spawn(run(app, owner, offer, attempt, reply));
    waiting
        .await
        .unwrap_or(Err(UNAVAILABLE))
        .map(Json)
        .map_err(error)
}

async fn run(
    app: App,
    owner: String,
    offer: Offer,
    attempt: Arc<Attempt>,
    reply: oneshot::Sender<Start>,
) {
    let (call, prepared, key, voice, claimed) = match prepare(&app, owner, &offer).await {
        Ok(prepared) => prepared,
        Err(why) => return attempt.failed(reply, why),
    };
    if attempt.closing() {
        claimed.release().await;
        return attempt.failed(reply, STALE);
    }
    let Ok(provider) = Provider::new(&app, key.clone()) else {
        claimed.release().await;
        return attempt.failed(reply, UNAVAILABLE);
    };
    let mut config = prepared.beginning(&call, MODEL);
    config["audio"] = json!({"output":{"voice":voice}});
    let offered_video = h264(&offer.sdp, "a=sendonly");
    let (id, sdp, socket) = match provider.negotiate(config, offer.sdp).await {
        Ok(answer) => answer,
        Err(why) => {
            claimed.release().await;
            return attempt.failed(reply, why);
        }
    };
    let video = offered_video && h264(&sdp, "a=recvonly");
    let result = json!({
        "attempt_id": offer.attempt_id, "session_id": id, "sdp": sdp,
        "mode": "api", "model": MODEL, "voice": voice, "video": video,
    });
    let (line, carrier) = Line::new();
    attempt.connected(carrier.heard, result, reply);
    let upstream = Upstream::attached(socket, key, id, provider, video);
    tokio::join!(
        session::carried_webrtc(&app, line, upstream, call, prepared),
        attempt.collect(carrier.told),
    );
    claimed.release().await;
    attempt.finished();
}

async fn prepare(
    app: &App,
    owner: String,
    offer: &Offer,
) -> Result<(Call, session::Prepared, String, String, Claimed), Refusal> {
    let (choice, access) = super::super::voice_plan(app, &app.fleet.directory());
    let Some(key) = app
        .ears
        .key("openai")
        .filter(|_| selected(&choice) && matches!(access.selected(&choice), Ok(None)))
    else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Oracle WebRTC requires configured OpenAI GPT-Live 1.2",
        ));
    };
    if offer.mode != "api" {
        return Err((
            StatusCode::CONFLICT,
            "Oracle voice account changed; refresh the connection settings",
        ));
    }
    if offer.podcast.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "Oracle WebRTC podcast context is unavailable on this Host",
        ));
    }
    let voice = choice["openai"]["voice"]
        .as_str()
        .ok_or(UNAVAILABLE)?
        .to_owned();
    let (asked, agent_id) = Asked::read(app, &offer.query(), false).await.map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "Invalid Oracle contact or thread selection",
        )
    })?;
    let claimed = app
        .oracle
        .calls
        .claim(app, &owner)
        .await
        .ok_or((StatusCode::CONFLICT, "An Oracle session is already active"))?;
    let token = ids::hex(16);
    let thread_id = open_thread(app, (&owner, &token), &asked, agent_id.as_deref()).await?;
    ensure_primary(app, &asked).await?;
    let call = Call {
        binary_audio: false,
        owner,
        token,
        thread_id,
        key: Some(key.clone()),
        asked,
    };
    let prepared = session::Prepared::read(app, &call)
        .await
        .ok_or(UNAVAILABLE)?;
    if let Some(id) = agent_id.as_deref()
        && tools::pinned_contact(app, &call.asked.contact, id).is_none()
    {
        return Err((StatusCode::BAD_REQUEST, call.asked.contact_changed()));
    }
    Ok((call, prepared, key, voice, claimed))
}

#[derive(Deserialize)]
struct Lookup {
    attempt_id: String,
    #[serde(default)]
    after: u64,
}

#[derive(Deserialize)]
struct Control {
    attempt_id: String,
    event: Value,
}

async fn status(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<Lookup>,
) -> Answered {
    let attempt = app
        .oracle
        .calls
        .webrtc
        .get(&owner(&principal)?, &query.attempt_id)
        .map_err(error)?;
    Ok(Json(attempt.snapshot(query.after)))
}

async fn control(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<Control>,
) -> Answered {
    let attempt = app
        .oracle
        .calls
        .webrtc
        .get(&owner(&principal)?, &request.attempt_id)
        .map_err(error)?;
    let command = phone::webrtc_event(&request.event)
        .ok_or_else(|| error((StatusCode::BAD_REQUEST, "Unsupported Oracle WebRTC command")))?;
    attempt.control(command).map_err(error)?;
    Ok(Json(json!({"accepted": true})))
}

async fn close(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<Lookup>,
) -> Answered {
    let attempt = app
        .oracle
        .calls
        .webrtc
        .get(&owner(&principal)?, &request.attempt_id)
        .map_err(error)?;
    let snapshot = attempt.close().await.map_err(error)?;
    Ok(Json(snapshot))
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/oracle/v2/capability", get(capability))
        .route("/oracle/v2/calls", post(create))
        .route("/oracle/v2/calls/status", get(status))
        .route("/oracle/v2/calls/control", post(control))
        .route("/oracle/v2/calls/close", post(close))
        .layer(DefaultBodyLimit::max(512 * 1024))
}

pub(super) fn work(rows: &[Delegation]) -> Value {
    let mut rows: Vec<_> = rows.iter().filter(|row| !row.session.is_empty()).collect();
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.delegation_id.cmp(&right.delegation_id))
    });
    let items: Vec<_> = rows.into_iter().take(50).map(|row| json!({
        "id":row.delegation_id, "session":row.session, "status":row.status.word(),
        "request":python::first(&row.request_text, 1000), "result":python::first(&row.result_text, 1000),
    })).collect();
    json!({"type":"oracle_v2.work","items":items})
}
