//! `GET`/`PUT /proactive-settings` and `POST /agent-proactive`.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use clarp_kernel::python;
use serde_json::{Value, json};

use super::{CHANGED, Choice, ROSTER_KIND, Settings, Track, ledger};
use crate::edge::{ApiError, App, Principal};

fn told(app: &App, settings: &Settings) -> Value {
    let day = super::day_of(&super::local_now(app));
    settings.told(ledger::taps_today(app, &day))
}

/// `GET /proactive-settings`: the global settings, both tracks off until the owner turns them on.
pub(crate) async fn get(State(app): State<App>) -> Json<Value> {
    let settings = Settings::of(&app.fleet.directory());
    Json(told(&app, &settings))
}

/// `PUT /proactive-settings` with any of its fields: changes them, answers all of them, and tells
/// every app (`proactive-settings-updated`).
pub(crate) async fn set(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    caller: Option<Extension<crate::edge::ToolCaller>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if principal.is_agent_request(&headers) {
        let who = crate::edge::format_agent_caller(caller.as_deref());
        eprintln!("clarp-host: agent request: PUT /proactive-settings ({who})");
    }
    let asked = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let mut settings = Settings::of(&app.fleet.directory());
    settings
        .apply(&asked)
        .map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, &why))?;
    app.fleet.set(settings.stored()).await?;
    let answer = told(&app, &settings);
    let mut event = answer.clone();
    event["type"] = json!(CHANGED);
    app.hub.publish(event, app.clock.now_ms());
    Ok(Json(answer))
}

/// `POST /agent-proactive` with `session` and `second_thought` and/or `lingering`
/// (`default`, `on`, `off`): one agent's own choices. Refused for an agent proactive thinking
/// never reads (409 `not_eligible`).
pub(crate) async fn agent_set(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    caller: Option<Extension<crate::edge::ToolCaller>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if principal.is_agent_request(&headers) {
        let who = crate::edge::format_agent_caller(caller.as_deref());
        eprintln!("clarp-host: agent request: POST /agent-proactive ({who})");
    }
    let bad = |words: &str| ApiError::new(StatusCode::BAD_REQUEST, words);
    let asked = serde_json::from_slice::<Value>(&body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| bad("bad json"))?;
    let session = python::strip(asked["session"].as_str().unwrap_or_default()).to_owned();
    let mut writes = Vec::new();
    for track in [Track::SecondThought, Track::Lingering] {
        if let Some(raw) = asked.get(track.word()) {
            let choice = raw.as_str().and_then(Choice::parse).ok_or_else(|| {
                bad(&format!(
                    "{} must be one of: default, on, off",
                    track.word()
                ))
            })?;
            writes.push((track, choice));
        }
    }
    if session.is_empty() || writes.is_empty() {
        return Err(bad("session and second_thought or lingering required"));
    }
    let member = app
        .anyone(&session)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such agent"))?;
    if !super::eligible(&member.record) {
        return Err(ApiError::new(StatusCode::CONFLICT, "not_eligible"));
    }
    let agent_id = member.record.agent_id.clone();
    app.fleet
        .set(
            writes
                .iter()
                .map(|(track, choice)| (track.agent_key(&agent_id), choice.word().to_owned()))
                .collect(),
        )
        .await?;
    app.hub.publish(
        json!({"type": "agent-roster", "kind": ROSTER_KIND, "session": member.record.session}),
        app.clock.now_ms(),
    );
    let mut answer = super::row_fields(&app.fleet.directory(), &member.record);
    answer["ok"] = json!(true);
    answer["session"] = json!(member.record.session);
    Ok(Json(answer))
}
