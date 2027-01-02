//! Authenticated WebRTC signalling. The HTTP client supplies a carrier for
//! the same Oracle conversation task as the audio WebSocket.
use super::*;
use axum::{Json, extract::DefaultBodyLimit, response::IntoResponse, routing::post};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::oneshot;

use crate::controls::ActingAgent;
use crate::edge::ApiError;
type Answered = Result<Json<Value>, ApiError>;

mod attempts;
mod instant;
pub(super) use instant::Tickets;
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

pub(in crate::oracle) fn pack_fields(
    profile: &mut Value,
    available: bool,
    settings: &Value,
    stored: Option<&str>,
) {
    for flag in [
        "instant_connect",
        "warp_dcid",
        "fork_reconnect",
        "screen_share",
    ] {
        profile[flag] = json!(available);
    }
    for setting in [
        "speech_eagerness",
        "standby_idle_timeout_s",
        "standby_vad_threshold",
        "store_sessions",
    ] {
        profile[setting] = settings[setting].clone();
    }
    profile["last_stored_session_id"] = json!(stored);
}

pub(in crate::oracle) fn capability_fields(
    profile: &mut Value,
    available: bool,
    settings: &Value,
    stored: Option<&str>,
) {
    pack_fields(profile, available, settings, stored);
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
    _: ActingAgent,
    Extension(principal): Extension<Principal>,
) -> Result<impl IntoResponse, ApiError> {
    let owner = owner(&principal)?;
    use crate::oracle::port::OracleControlPort;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(app.status_payload(Some(owner)).await["v2"].clone()),
    ))
}

/// Whose call it is: an agent, which [`ActingAgent`] let in, holds the administrator's.
fn owner(principal: &Principal) -> Result<String, ApiError> {
    caller(principal)
}

#[derive(Deserialize)]
struct Offer {
    attempt_id: String,
    sdp: String,
    #[serde(default = "api_mode")]
    mode: String,
    dcid: Option<u16>,
    #[serde(default)]
    oracle_session: String,
    thread_id: Option<String>,
    #[serde(default)]
    new_conversation: bool,
    delegation_strategy: Option<String>,
    podcast: Option<Value>,
}

fn api_mode() -> String {
    "api".into()
}

impl Offer {
    fn validate(&self) -> Result<(), Refusal> {
        if !opaque_id(&self.attempt_id) || !valid_sdp(&self.sdp) || self.dcid == Some(u16::MAX) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Invalid Oracle attempt ID, SDP offer or dcid",
            ));
        }
        Ok(())
    }

    fn transport(&self) -> Value {
        let mut transport = json!({"type": "webrtc", "sdp": self.sdp});
        if let Some(dcid) = self.dcid {
            transport["dcid"] = json!(dcid);
        }
        transport
    }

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
    ActingAgent(by_a_tool): ActingAgent,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Answered {
    let owner = owner(&principal)?;
    let fingerprint = Sha256::digest(python::canonical(&raw)).into();
    if raw.get("mode").is_none() {
        return Err(error(BAD_REQUEST));
    }
    let offer: Offer = decode(raw)?;
    offer.validate().map_err(error)?;
    let attempts = &app.oracle.calls.webrtc;
    let (attempt, started) = attempts
        .reserve(&owner, &offer.attempt_id, fingerprint)
        .map_err(error)?;
    if !started {
        return attempt.start_result().map(Json).map_err(error);
    }
    attempt.by_a_tool.has_a_part(by_a_tool);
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
    let started = async {
        let (provider, key, settings) = provider_for(&app, &offer)?;
        let claimed = claim(&app, &owner).await?;
        let asked = read_offer(&app, &offer).await?;
        let setup = setup(&app, owner, asked, key, true).await?;
        if attempt.closing() {
            return Err(STALE);
        }
        let config = setup.config(&settings);
        let (id, answer, socket) = provider.negotiate(offer.transport(), config).await?;
        let video = video(&offer.sdp, &answer);
        let voice = settings["voice"].as_str().ok_or(UNAVAILABLE)?.to_owned();
        let result = json!({
            "attempt_id": offer.attempt_id, "session_id": id, "sdp": answer,
            "mode": "api", "model": MODEL, "voice": voice, "video": video,
        });
        let upstream = Upstream::attached(socket, setup.key()?.to_owned(), id, provider, video);
        let stored_voice = (settings["store_sessions"] == true).then_some(voice);
        Ok((setup, claimed, result, upstream, stored_voice))
    }
    .await;
    carry_started(&app, attempt, reply, started).await;
}

const BAD_REQUEST: Refusal = (StatusCode::BAD_REQUEST, "Invalid Oracle WebRTC request");

fn decode<T: serde::de::DeserializeOwned>(raw: Value) -> Result<T, ApiError> {
    serde_json::from_value(raw).map_err(|_| error(BAD_REQUEST))
}

fn video(offer: &str, answer: &str) -> bool {
    h264(offer, "a=sendonly") && h264(answer, "a=recvonly")
}

fn provider_for(app: &App, offer: &Offer) -> Result<(Provider, String, Value), Refusal> {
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
            "Oracle WebRTC podcast context is unavailable on this computer",
        ));
    }
    let provider = Provider::new(app, key.clone()).map_err(|_| UNAVAILABLE)?;
    Ok((provider, key, choice["openai"].clone()))
}

type Selection = (Asked, Option<String>);

async fn read_offer(app: &App, offer: &Offer) -> Result<Selection, Refusal> {
    Asked::read(app, &offer.query(), false)
        .await
        .map_err(|why| {
            let why = if why == MIND_KEEPS_OFF_THE_CLOUD {
                MIND_KEEPS_OFF_THE_CLOUD
            } else {
                "Invalid Oracle contact or thread selection"
            };
            (StatusCode::BAD_REQUEST, why)
        })
}

async fn claim(app: &App, owner: &str) -> Result<Claimed, Refusal> {
    app.oracle
        .calls
        .claim(app, owner)
        .await
        .ok_or((StatusCode::CONFLICT, "An Oracle session is already active"))
}

struct Setup {
    call: Call,
    prepared: session::Prepared,
    agent: Option<String>,
}

impl Setup {
    fn key(&self) -> Result<&str, Refusal> {
        self.call.key.as_deref().ok_or(UNAVAILABLE)
    }

    fn config(&self, settings: &Value) -> Value {
        let mut config = self.prepared.beginning(&self.call, MODEL);
        clarp_oracle::openai::configure_session(&mut config, settings, true);
        config
    }
}

async fn setup(
    app: &App,
    owner: String,
    (mut asked, agent): Selection,
    key: String,
    activate: bool,
) -> Result<Setup, Refusal> {
    let token = ids::hex(16);
    let agent_id = agent.as_deref();
    let thread_id = if activate {
        let thread_id = open_thread(app, (&owner, &token), &asked, agent_id).await?;
        ensure_primary(app, &asked).await?;
        thread_id
    } else {
        let existing = resolve_thread(app, (&owner, &token), &asked, agent_id, None).await?;
        // Bind prepared history to the same thread when the client attaches.
        asked.thread_id = existing.clone();
        asked.fresh = existing.is_none();
        existing.unwrap_or_default()
    };
    if let Some(id) = agent_id
        && tools::pinned_contact(app, &asked.contact, id).is_none()
    {
        return Err((StatusCode::BAD_REQUEST, asked.contact_changed()));
    }
    let call = Call {
        binary_audio: false,
        by_a_tool: ByATool::default(),
        owner,
        token,
        thread_id,
        key: Some(key),
        asked,
    };
    let prepared = session::Prepared::read_for(app, &call, activate)
        .await
        .ok_or(UNAVAILABLE)?;
    Ok(Setup {
        call,
        prepared,
        agent,
    })
}

type Started = Result<(Setup, Claimed, Value, Upstream, Option<String>), Refusal>;

async fn carry_started(
    app: &App,
    attempt: Arc<Attempt>,
    reply: oneshot::Sender<Start>,
    started: Started,
) {
    let (mut setup, claimed, result, mut upstream, stored_voice) = match started {
        Ok(started) => started,
        Err(why) => return attempt.failed(reply, why),
    };
    setup.call.by_a_tool = attempt.by_a_tool.clone();
    upstream.store_recording(stored_voice);
    let (line, carrier) = Line::new();
    attempt.connected(carrier.heard, result, reply);
    tokio::join!(
        session::carried_webrtc(app, line, upstream, setup.call, setup.prepared),
        attempt.collect(carrier.told),
    );
    claimed.release().await;
    attempt.finished();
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
    _: ActingAgent,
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
    ActingAgent(by_a_tool): ActingAgent,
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
    attempt.by_a_tool.has_a_part(by_a_tool);
    attempt.control(command).map_err(error)?;
    Ok(Json(json!({"accepted": true})))
}

async fn close(
    State(app): State<App>,
    _: ActingAgent,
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
        .route("/oracle/v2/calls/prepare", post(instant::prepare))
        .route("/oracle/v2/calls/refresh", post(instant::refresh))
        .route("/oracle/v2/calls/attach", post(instant::attach))
        .route("/oracle/v2/calls/fork", post(instant::fork))
        .route("/oracle/v2/calls/status", get(status))
        .route("/oracle/v2/calls/control", post(control))
        .route("/oracle/v2/calls/close", post(close))
        .layer(DefaultBodyLimit::max(512 * 1024))
}

/// How many delegations one `oracle_v2.work` event holds, and how much of each text.
const WORK_SHOWN: usize = 50;
const WORK_TEXT_SIGNS: usize = 1000;

pub(super) fn work(rows: &[Delegation]) -> Value {
    let mut rows: Vec<_> = rows.iter().filter(|row| !row.session.is_empty()).collect();
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.delegation_id.cmp(&right.delegation_id))
    });
    let total = rows.len();
    // One event of a data channel is small: what is not whole here says so, and is whole in
    // `GET /oracle/delegations?all=1`.
    let items: Vec<_> = rows
        .into_iter()
        .take(WORK_SHOWN)
        .map(|row| {
            let request = python::first(&row.request_text, WORK_TEXT_SIGNS);
            let result = python::first(&row.result_text, WORK_TEXT_SIGNS);
            json!({
                "id": row.delegation_id, "session": row.session, "status": row.status.word(),
                "created_at_ms": row.created_at, "updated_at_ms": row.updated_at,
                "request": request, "result": result,
                "request_truncated": request.len() < row.request_text.len(),
                "result_truncated": result.len() < row.result_text.len(),
            })
        })
        .collect();
    json!({"type":"oracle_v2.work", "omitted": total - items.len(), "items": items})
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn work_preserves_historical_delegation_times_in_milliseconds() {
        let completed: Delegation = serde_json::from_value(json!({
            "delegation_id": "odel-old", "owner_principal": "phone", "trace_id": "trace",
            "client_msg_id": "message", "agent_id": "agent", "session": "demo",
            "backend_session_id": "backend", "request_text": "Check", "status": "completed",
            "result_message_id": "reply", "result_text": "Done.", "error": "",
            "created_at": 1_796_515_200_123_i64, "updated_at": 1_796_515_245_678_i64,
            "delivered_at": 1_796_515_300_000_i64,
        }))
        .unwrap();
        let mut failed = completed.clone();
        failed.delegation_id = "odel-new".into();
        failed.status = clarp_kernel::oracle::delegations::Status::Failed;
        failed.created_at = 1_798_329_600_111;
        failed.updated_at = 1_798_329_607_222;

        let event = work(&[completed, failed]);
        assert_eq!(event["type"], "oracle_v2.work");
        let items = event["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "failed");
        assert_eq!(items[0]["created_at_ms"], 1_798_329_600_111_i64);
        assert_eq!(items[0]["updated_at_ms"], 1_798_329_607_222_i64);
        assert_eq!(items[1]["status"], "completed");
        assert_eq!(items[1]["created_at_ms"], 1_796_515_200_123_i64);
        assert_eq!(items[1]["updated_at_ms"], 1_796_515_245_678_i64);
    }

    #[test]
    fn work_that_is_not_told_whole_says_so() {
        let row = |n: usize, result: &str| -> Delegation {
            serde_json::from_value(json!({
                "delegation_id": format!("odel-{n:03}"), "owner_principal": "phone",
                "trace_id": "trace", "client_msg_id": "message", "delivered_at": null,
                "agent_id": "agent", "session": "demo", "backend_session_id": "backend",
                "request_text": "Check", "status": "completed", "result_message_id": "reply",
                "result_text": result, "error": "", "created_at": 1, "updated_at": 1_000 - n,
            }))
            .unwrap()
        };
        let long = "é".repeat(WORK_TEXT_SIGNS + 1);
        let mut rows: Vec<Delegation> = (0..WORK_SHOWN + 7).map(|n| row(n, "Done.")).collect();
        rows[0].result_text = long;
        let told = work(&rows);
        assert_eq!(told["omitted"], 7);
        let items = told["items"].as_array().unwrap();
        assert_eq!(items.len(), WORK_SHOWN);
        assert_eq!(items[0]["result_truncated"], true);
        assert_eq!(items[0]["request_truncated"], false);
        assert_eq!(items[1]["result_truncated"], false);
        assert_eq!(work(&rows[1..3])["omitted"], 0);
    }
}
