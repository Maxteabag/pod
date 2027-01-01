//! What the user's app asks of the model that thinks along: `/call-thinking/sessions`. Nobody
//! else can: no agent, no other Host, and no other device of this one.
use super::calls::{Call, Heard, Whose};
use super::{own_app, settings};
use crate::edge::{ApiError, App, Principal};
use crate::fleet::Member;
use crate::live_agent::inspector::Segment;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use clarp_kernel::call_thinking::{Mode, NOT_A_VALUE};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

type Answer = Result<Json<Value>, ApiError>;

const OFF: &str = "it is switched off in the settings";

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/call-thinking/settings",
            get(settings::get).post(settings::set),
        )
        .route("/call-thinking/sessions", post(open))
        .route("/call-thinking/sessions/{id}", axum::routing::delete(end))
        .route("/call-thinking/sessions/{id}/words", put(words))
        .route("/call-thinking/sessions/{id}/timeline", get(timeline))
}

#[derive(Deserialize)]
struct Open {
    /// The agent, by its session or its id.
    #[serde(alias = "agent")]
    session: String,
    #[serde(default)]
    scope: settings::Scope,
    call_id: Option<String>,
    /// Left out, it is as the owner set it. An app can ask for less than that, never for more.
    mode: Option<String>,
}

#[derive(Deserialize)]
struct Words {
    nonce: String,
    revision: u64,
    #[serde(default)]
    unsettled: String,
    #[serde(default)]
    segments: Vec<Segment>,
}

fn users(app: &App, principal: &Principal, headers: &HeaderMap) -> Result<String, ApiError> {
    own_app(app, principal, headers)
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "only the user's own app can do this"))
}

fn open_to(app: &App, session: &str, principal: &Principal) -> Result<(), ApiError> {
    let now = app.clock.now_ms();
    let device = principal.device_id();
    match app
        .lockdown
        .blocked_for_session_for_caller(now, session, device)
    {
        Some(summary) => Err(crate::lockdown::locked_api_error(&summary)),
        None => Ok(()),
    }
}

/// The caller's own, where there is one of this name. Another's is as none.
fn theirs(
    app: &App,
    id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Arc<Call>, ApiError> {
    let owner = users(app, principal, headers)?;
    let call = app.mouth.thinkers.get(id);
    call.filter(|call| call.whose.owner == owner)
        .ok_or_else(|| gone("nobody thinks along under this id"))
}

fn gone(why: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, why)
}

fn nobody(mode: Mode, why: &str) -> Answer {
    Ok(Json(json!({
        "session_id": null, "nonce": null, "mode": mode, "helper_available": false,
        "unavailable_reason": why,
    })))
}

async fn open(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(asked): Json<Open>,
) -> Answer {
    let owner = users(&app, &principal, &headers)?;
    let wanted = asked.mode.as_deref().map(|word| {
        Mode::named(word).ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, NOT_A_VALUE))
    });
    let wanted = wanted.transpose()?;
    let named: Option<Arc<Member>> = app.fleet.directory().named(asked.session.trim()).cloned();
    let member = named
        .filter(|member| member.record.archived_at_ms.is_none())
        .ok_or_else(|| gone("no such agent"))?;
    open_to(&app, &member.record.session, &principal)?;
    let agent_id = &member.record.agent_id;
    let call_id = match (asked.scope, asked.call_id) {
        (settings::Scope::Call, Some(id)) => {
            let id = id.trim().to_owned();
            if !app.calls.is_theirs(&app, (&owner, &id, agent_id)).await {
                return Err(gone("you are in no such call with this agent"));
            }
            Some(id)
        }
        (settings::Scope::VoiceMessage, None) => None,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "call_id belongs to calls only",
            ));
        }
    };
    let mode = asked.scope.mode_of(&app, agent_id).runs();
    if wanted == Some(Mode::Off) || mode == Mode::Off {
        return nobody(Mode::Off, OFF);
    }
    let whose = Whose { owner, call_id };
    match app.mouth.thinkers.open(&app, &member, whose, mode).await {
        Err(why) => nobody(mode, &why),
        Ok(call) if asked.scope.mode_of(&app, agent_id) == Mode::Off => {
            app.mouth.thinkers.end(&call.id, OFF);
            nobody(Mode::Off, OFF)
        }
        Ok(call) => Ok(Json(json!({
            "session_id": call.id, "nonce": call.nonce(), "mode": call.mode,
            "helper_available": true, "helper": helper(&call),
        }))),
    }
}

/// Whose model it is, as the user is shown it.
fn helper(call: &Call) -> Value {
    let helper = call.thinker.helper();
    json!({
        "backend": helper.backend, "model": helper.model, "effort": helper.effort,
        "own_provider": helper.binding.is_some(),
    })
}

async fn words(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(said): Json<Words>,
) -> Answer {
    let call = theirs(&app, &id, &principal, &headers)?;
    open_to(&app, &call.session, &principal)?;
    if let Err(why) = call.thinker.fits(&app) {
        // Another model, folder, provider or conversation needs another helper.
        app.mouth.thinkers.end(&id, &why);
        return Err(gone(&why));
    }
    if call.whose.call_id.is_none() && !said.segments.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "send the full voice message in unsettled",
        ));
    }
    let revision = said.revision;
    let words = (revision, said.unsettled.as_str());
    let accepted = match call.hear(&app, &said.nonce, words, said.segments) {
        Heard::Taken => true,
        Heard::Late => false,
        Heard::Over(next) => {
            let why = "these words are over";
            let body = json!({"error": why, "nonce": next});
            return Err(ApiError::custom(StatusCode::CONFLICT, why, body));
        }
        Heard::Unknown => {
            let why = "there are no words of this nonce";
            return Err(ApiError::new(StatusCode::FORBIDDEN, why));
        }
    };
    Ok(Json(json!({
        "ok": true, "accepted": accepted, "revision": revision, "nonce": said.nonce,
    })))
}

async fn timeline(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let call = theirs(&app, &id, &principal, &headers)?;
    open_to(&app, &call.session, &principal)?;
    let mut told = call.status();
    told["nonce"] = json!(call.nonce());
    told["helper_available"] = json!(true);
    told["helper"] = helper(&call);
    told["utterances"] = call.utterances().into();
    Ok(Json(told))
}

async fn end(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    theirs(&app, &id, &principal, &headers)?;
    app.mouth.thinkers.end(&id, "the app ended it");
    Ok(Json(json!({"ok": true})))
}
