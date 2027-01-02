//! The Oracle on this Host: its contact, the voice it speaks with, what it hands to agents,
//! and its calls.
//!
//! The Oracle is the voice a user speaks with hands-free. What it is asked to look into it
//! hands to one agent, its contact: the Host keeps who that is (`GET` and `POST
//! /oracle/contact`), and the owner's choice of voice model a call of it can
//! run on (`GET`, `PUT` and `POST /oracle/voice-provider`). Both are kept among the Host's settings
//! under the names the Python Host keeps them under. The rules are in
//! [`clarp_kernel::oracle`]; the routes answer as the Python Host's
//! (`server/lib/routes/oracle.py`).
//!
//! What calls it can hold it says itself (`GET /oracle/status`): an app offers a call where
//! that says one can be held, and no more than is said there.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use clarp_kernel::oracle::{
    self, Agent, ELEVEN_MODEL_KEY, ElevenVoice, PRIMARY_BACKEND_KEY, PRIMARY_EFFORT_KEY,
    PRIMARY_MODEL_KEY, VOICE_KEY, Voices,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::edge::{ApiError, App, Principal};
use crate::fleet::{Directory, Member, NotMade};
use crate::owner::{self, OwnerFile};
use crate::personas::object;

mod call;
pub(crate) mod delegations;
mod delegations_port;
mod elevenlabs;
pub(crate) mod handoffs;
mod managed;
pub(crate) mod memory;
mod owed;
mod port;
mod realtime;
mod router;
mod tools;
mod upstream;

pub use delegations_port::{OracleDelegationsPort, routes_for as delegation_routes_for};
pub use port::OracleControlPort;

type Answered = Result<Json<Value>, ApiError>;

/// The Oracle's desk: one request at a time reads what is kept of the Oracle and writes it,
/// so that a contact chosen while a stale one is being let go is not let go with it.
#[derive(Default)]
pub struct Desk {
    turn: Mutex<()>,
    /// What the Oracle handed to agents: read from what was kept when it is first asked
    /// for, and read and written by one request at a time.
    delegations: Mutex<Option<clarp_kernel::oracle::delegations::Book>>,
    /// The memory of the Oracle's threads: read from what was kept when it is first asked
    /// for, and asked by one question at a time.
    threads: Mutex<Option<clarp_kernel::oracle::threads::Memory>>,
    /// The calls that are open, by the phone each is of.
    calls: call::Calls,
    /// The handoffs: calls put through to agents, and back.
    handoffs: handoffs::Handoffs,
}

/// What of the Oracle runs by itself from the start of the Host: the deadlines of handoffs.
pub fn run(app: &App) {
    handoffs::run(app);
}

pub(crate) use call::zone_of_this_machine;
pub(crate) use delegations::{acknowledge_live, handed as live_ask, rows_of as live_rows};
pub(crate) use handoffs::put_through;
pub(crate) use router::asked as route_voice;

/// The agents of this Host, as a contact is held against them. Its janitors are apart from
/// its roster and are not among them: a janitor is no agent a contact names.
fn agents(directory: &Directory) -> Vec<Agent<'_>> {
    let roster = directory.members.iter();
    roster
        .map(|member| {
            let record = &member.record;
            let parent = record.parent_agent_id.as_deref();
            Agent {
                session: &record.session,
                persona: &record.persona,
                archived: record.archived_at_ms.is_some(),
                janitor: false,
                helper: record.role == "helper",
                child: parent.is_some_and(|parent| !parent.is_empty()),
            }
        })
        .collect()
}

/// Keep the session readable by older Hosts. Publish the identity that owns it
/// in the same fleet write, including when the choice is cleared.
async fn keep_contact(app: &App, member: Option<&Member>) -> Result<(), ApiError> {
    let (session, id) = member
        .map(|m| (m.record.session.clone(), m.record.agent_id.clone()))
        .unwrap_or_default();
    app.fleet
        .set(vec![
            (oracle::CONTACT_KEY.into(), session),
            (oracle::CONTACT_AGENT_KEY.into(), id),
        ])
        .await?;
    Ok(())
}

/// Reads the stored internal Oracle primary configuration `(backend, model, effort)`.
fn primary_config(directory: &Directory) -> clarp_oracle::PrimaryConfig {
    clarp_oracle::resolve_primary_config(
        directory.setting(PRIMARY_BACKEND_KEY),
        directory.setting(PRIMARY_MODEL_KEY),
        directory.setting(PRIMARY_EFFORT_KEY),
        clarp_backend::canonical_id,
        |b| clarp_backend::by_id(b).is_some(),
        |backend, effort| clarp_kernel::roster::effort(effort, clarp_backend::efforts(backend)),
    )
}

/// JSON payload for `GET /oracle/primary` and `POST /oracle/primary`.
fn primary_payload(app: &App) -> Value {
    clarp_oracle::primary_payload(&effective_primary(app, &app.fleet.directory()))
}

/// Derive the anonymous agent's default at provisioning time. Keeping it out of the
/// owner's settings lets a new signed policy change the default on the next delegation.
fn effective_primary(app: &App, directory: &Directory) -> clarp_oracle::PrimaryConfig {
    let configured = [PRIMARY_BACKEND_KEY, PRIMARY_MODEL_KEY, PRIMARY_EFFORT_KEY]
        .into_iter()
        .any(|key| directory.setting(key).is_some_and(|s| !s.trim().is_empty()));
    if configured {
        return primary_config(directory);
    }
    let routing = crate::config::EffectiveGateway::for_app(app);
    if !routing.profiles_only() {
        return primary_config(directory);
    }
    // With no profile, leave the model empty. Dispatch still requires a
    // permitted gateway profile before admitting any work.
    clarp_oracle::PrimaryConfig {
        backend: clarp_backend::gateway::ID.to_string(),
        model: routing.default_profile_id().unwrap_or_default().to_string(),
        effort: String::new(),
    }
}

/// Lazily provisions the anonymous internal Oracle primary agent (`oracle-internal`) with the
/// current `oracle.primary_*` settings, or synchronizes it if its backend/model/effort changed.
pub(super) async fn ensure_internal_primary(app: &App) -> Result<Arc<Member>, String> {
    let cfg = {
        let directory = app.fleet.directory();
        let cfg = effective_primary(app, &directory);
        if let Some(existing) = directory.oracle_internal()
            && existing.record.backend == cfg.backend
            && existing.record.model == cfg.model
            && existing.record.effort == cfg.effort
            && existing.record.archived_at_ms.is_none()
        {
            return Ok(existing.clone());
        }
        cfg
    };
    let ensured = app
        .fleet
        .ensure_oracle_internal(cfg.backend, cfg.model, cfg.effort)
        .await
        .map_err(|why| why.0)?;
    if let Err(why) = ensured {
        let msg = match why {
            NotMade::Refused(msg) => msg,
            NotMade::Occupied { session, .. } => format!("session already occupied: {session}"),
            NotMade::Told(told) => told.message,
        };
        return Err(msg);
    }
    app.fleet
        .directory()
        .oracle_internal()
        .cloned()
        .ok_or_else(|| "internal Oracle primary agent unavailable".to_string())
}

/// `GET /oracle/primary`: configuration of the anonymous internal Oracle primary agent.
async fn primary<P: OracleControlPort>(State(port): State<P>) -> Json<Value> {
    Json(port.primary_read().await)
}

/// `POST /oracle/primary` with optional `{"backend", "model", "effort"}`: validates, persists,
/// and immediately applies changes to the internal Oracle agent if already provisioned.
async fn configure_primary<P: OracleControlPort>(State(port): State<P>, body: Bytes) -> Answered {
    let said = object(&body)?;
    port.primary_update(said).await.map(Json)
}

/// `GET /oracle/contact`: the contact, held against the agents there are now. One that
/// names no agent any more is let go and said to be stale, once.
async fn contact<P: OracleControlPort>(State(port): State<P>) -> Answered {
    port.contact_read().await.map(Json)
}

/// `POST /oracle/contact` with `{"session": "<a session, a name, or nothing>"}`: the contact
/// is chosen, or cleared. A name that is no one agent's is refused, and what was kept stays.
async fn choose_contact<P: OracleControlPort>(State(port): State<P>, body: Bytes) -> Answered {
    let said = object(&body)?;
    let named = said.get("session").cloned().unwrap_or(Value::Null);
    port.contact_choose(named).await.map(Json)
}

/// What is told of the voice a call of the Oracle runs on: the choice a phone made over the
/// owner's file and which provider keys this Host has. The owner's file is read now.
fn voice_told(app: &App, directory: &Directory) -> Value {
    voice_plan(app, directory).0
}

fn openai_settings(file: &toml::Table, model: &str) -> Value {
    let saved = file
        .get("oracle")
        .and_then(|section| section.get("openai_live"))
        .and_then(|saved| serde_json::to_value(saved).ok())
        .unwrap_or_default();
    clarp_oracle::openai::settings(&saved, model)
}

fn oracle_voice_file(app: &App) -> OwnerFile {
    // An environment-supplied API key can be used without a named speech file.
    OwnerFile::new(Some(
        app.config
            .speech_keys
            .clone()
            .unwrap_or_else(|| app.config.data_dir.join("oracle-voice.toml")),
    ))
}

fn live_settings(app: &App) -> Value {
    let file = oracle_voice_file(app).read().unwrap_or_default();
    openai_settings(&file, app.config.live_model)
}

fn voice_plan(app: &App, directory: &Directory) -> (Value, managed::Access) {
    let access = managed::Access::resolve(app, directory);
    let owners = OwnerFile::new(app.config.speech_keys.clone());
    let file = owners.read().unwrap_or_default();
    let text = |name: &str| owner::text_at(&file, &["oracle", name]);
    let (configured, model, voice) = (
        text("voice_provider"),
        text("gemini_model"),
        text("gemini_voice"),
    );
    let said = owner::voices(&file);
    let eleven_model = text("elevenlabs_model");
    let eleven_voice = text("elevenlabs_voice");
    let muse_voice = text("muse_voice");
    // A managed Host should offer a callable default before a phone has ever
    // opened the picker. Explicit phone and file choices still win.
    let managed_default = matches!(access, managed::Access::Live(_))
        || (matches!(access, managed::Access::Unavailable)
            && (app.config.gateway.managed_mode || app.mouth.central.live_reserved()));
    let voices = Voices {
        kept: directory.setting(VOICE_KEY),
        configured: configured
            .as_deref()
            .or(managed_default.then_some("gemini")),
        has_gemini_key: match &access {
            managed::Access::Live(_) => true,
            managed::Access::Personal => owners.key("gemini").is_some(),
            _ => false,
        },
        model: directory
            .setting(oracle::GEMINI_MODEL_KEY)
            .and_then(oracle::gemini_model)
            .or(model.as_deref())
            .unwrap_or(""),
        voice: voice.as_deref().unwrap_or(""),
        of_oracle: said.gemini_voice_for("Oracle"),
        usual: &said.gemini_voice,
        elevenlabs: eleven_realtime_enabled(&file).then(|| ElevenVoice {
            has_key: OwnerFile::key_from(Some(&file), "elevenlabs").is_some(),
            model: directory
                .setting(ELEVEN_MODEL_KEY)
                .and_then(oracle::eleven_model)
                .or_else(|| eleven_model.as_deref().and_then(oracle::eleven_model))
                .unwrap_or(oracle::ELEVEN_MODELS[0]),
            voice: eleven_voice.as_deref().unwrap_or(oracle::ELEVEN_VOICE),
        }),
        muse: (matches!(access, managed::Access::Personal) && owners.key("muse").is_some()).then(
            || {
                directory
                    .setting(oracle::MUSE_VOICE_KEY)
                    .and_then(oracle::muse_voice)
                    .or_else(|| muse_voice.as_deref().and_then(oracle::muse_voice))
                    .unwrap_or(oracle::MUSE_VOICE)
            },
        ),
    };
    let mut choice = voices.status();
    if managed_default {
        choice["default"] = json!("gemini");
    }
    // Only an owner can select the personal Realtime protocol. A phone
    // cannot change a model or send a URL through the provider picker.
    if choice["provider"] == "openai"
        && choice["selected"] == "openai"
        && !matches!(access, managed::Access::Denied)
        && text("openai_model").as_deref() == Some(clarp_oracle::realtime::MODEL)
    {
        choice["openai"] = json!({
            "model": clarp_oracle::realtime::MODEL,
            "voice": clarp_oracle::realtime::VOICE,
        });
    }
    if matches!(access, managed::Access::Personal)
        && app
            .config
            .speech_keys
            .as_ref()
            .is_some_and(|path| path.is_file())
    {
        choice["muse_key_configurable"] = json!(true);
    }
    access.project(&mut choice);
    if matches!(access, managed::Access::Personal) {
        choice["gemini"]["models"] = json!(oracle::GEMINI_MODELS);
        if choice["openai"].is_null() {
            choice["openai"] = if app.config.speech_keys.is_some() {
                openai_settings(&file, app.config.live_model)
            } else {
                live_settings(app)
            };
        }
    }
    (choice, access)
}

/// The release owner enables this only on a Host qualified for the new voice.
fn eleven_realtime_enabled(file: &toml::Table) -> bool {
    file.get("oracle")
        .and_then(|oracle| oracle.get("eleven_realtime_enabled"))
        .and_then(toml::Value::as_bool)
        == Some(true)
}

#[derive(serde::Deserialize)]
struct VoicePicker {
    provider_models: Option<String>,
}

impl VoicePicker {
    fn show(&self, choice: Value) -> Value {
        clarp_oracle::project_voice_picker(self.provider_models.as_deref(), choice)
    }
}

/// `GET /oracle/voice-provider`: which voice model a call of the Oracle runs on.
async fn voice<P: OracleControlPort>(
    State(port): State<P>,
    Query(picker): Query<VoicePicker>,
) -> Json<Value> {
    Json(picker.show(port.voice_read().await))
}

/// `PUT /oracle/voice-provider` (also legacy POST) chooses the voice of future calls.
/// Validate the model before keeping any part of the choice.
async fn choose_voice<P: OracleControlPort>(
    State(port): State<P>,
    Query(picker): Query<VoicePicker>,
    body: Bytes,
) -> Answered {
    let said = object(&body)?;
    let named = said.get("provider").unwrap_or(&Value::Null);
    let chosen = oracle::choose_voice(named);
    let chosen = chosen.map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, why))?;
    let model = match (chosen, said.get("model")) {
        ("gemini", Some(model)) => Some(
            model
                .as_str()
                .and_then(oracle::gemini_model)
                .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Unknown Gemini Live model"))?
                .to_owned(),
        ),
        ("elevenlabs", Some(model)) => Some(
            model
                .as_str()
                .and_then(oracle::eleven_model)
                .ok_or_else(|| {
                    ApiError::new(StatusCode::BAD_REQUEST, "Unknown Eleven Realtime model")
                })?
                .to_owned(),
        ),
        ("muse", Some(model)) if model != oracle::MUSE_MODEL => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Unknown Muse Realtime Voice model",
            ));
        }
        _ => None,
    };
    let voice = match (chosen, said.get("voice")) {
        ("muse", Some(voice)) => Some(
            voice
                .as_str()
                .and_then(oracle::muse_voice)
                .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Invalid Muse voice ID"))?
                .to_owned(),
        ),
        _ => None,
    };
    let openai = if chosen == "openai" {
        clarp_oracle::openai::patch(&said).map_err(|field| {
            ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid OpenAI {field}"))
        })?
    } else {
        Default::default()
    };
    let told = port.voice_choose(chosen, model, voice, openai).await?;
    Ok(Json(picker.show(told)))
}

/// `GET /oracle/status`: what calls of the Oracle this Host can hold.
async fn status<P: OracleControlPort>(
    State(port): State<P>,
    principal: Option<Extension<Principal>>,
) -> impl axum::response::IntoResponse {
    let owner = principal.and_then(|Extension(principal)| {
        if matches!(principal, Principal::Tools) {
            return None;
        }
        crate::calls::caller(&principal).ok()
    });
    (
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(port.status_payload(owner).await),
    )
}

/// Generic SOLID router for the Oracle control-plane routes.
pub fn control_routes_for<P: OracleControlPort>() -> Router<P> {
    Router::new()
        .route("/oracle/status", get(status::<P>))
        .route(
            "/oracle/contact",
            get(contact::<P>).post(choose_contact::<P>),
        )
        .route(
            "/oracle/primary",
            get(primary::<P>).post(configure_primary::<P>),
        )
        .route(
            "/oracle/voice-provider",
            get(voice::<P>)
                .post(choose_voice::<P>)
                .put(choose_voice::<P>),
        )
}

async fn save_muse_key(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Answered {
    if app.config.auth_token.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Sign in as the owner of this computer first.",
        ));
    }
    let refusal = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the owner of this computer can do this.",
        )
    };
    let owner = principal.connector_owner(&app);
    let what = "save the Oracle's Meta API key";
    crate::controls::owner_or_agent(&app, &principal, &headers, what, owner, refusal).await?;
    let request = serde_json::from_slice::<Value>(&body).ok();
    let Some(key) = request
        .as_ref()
        .and_then(|value| value["api_key"].as_str())
        .map(str::trim)
        .filter(|key| {
            (16..=1024).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
        })
    else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Invalid Meta Model API key",
        ));
    };
    let _turn = app.oracle.turn.lock().await;
    let directory = app.fleet.directory();
    let (choice, _) = voice_plan(&app, &directory);
    if choice["muse_key_configurable"] != true {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Meta API keys can only be set on a personal computer with a speech configuration file",
        ));
    }
    let file = OwnerFile::new(app.config.speech_keys.clone());
    file.set_muse_key(key).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The computer could not update its speech configuration",
        )
    })?;
    Ok(Json(voice_told(&app, &directory)))
}

pub fn routes() -> Router<App> {
    control_routes_for::<App>()
        .route(
            "/oracle/muse-key",
            put(save_muse_key).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/oracle/transcript", get(memory::transcript))
        .merge(delegations::routes())
        .merge(handoffs::routes())
        .merge(call::routes())
}

/// Read the same fleet status or transcript the Oracle would show. The live
/// call has already selected this session from its own frozen team.
pub(crate) async fn live_read(
    app: &App,
    principal: &str,
    tool: &str,
    session: &str,
    limit: usize,
) -> Value {
    tools::execute(
        app,
        ((principal, false), ""),
        (tool, &json!({"agent":session,"limit":limit}), ""),
    )
    .await
    .receipt
    .unwrap_or_else(|| json!({"error":"agent not running"}))
}
