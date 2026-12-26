//! What the apps ask of the heartbeat: the owner's settings, an agent's switch, its cadence.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_kernel::heartbeat::{self as rules, Settings};
use clarp_kernel::python;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::{caught_up, out_of_quiet, seconds, seen};
use crate::edge::{self, ApiError, App};
use crate::fleet::Amend;

fn refuse(status: StatusCode, why: &str) -> Response {
    ApiError::new(status, why).into_response()
}

/// What a request says: an object, or nothing at all, which is an empty one.
fn said(bytes: &Bytes) -> Option<serde_json::Map<String, Value>> {
    let said = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(bytes).unwrap_or(Value::Null)
    };
    match said {
        Value::Object(fields) => Some(fields),
        _ => None,
    }
}

fn shown(settings: &Settings) -> Response {
    let shown = json!({
        "ok": true,
        "settings": settings.shown(),
        "heartbeat_prompt": rules::PROMPT,
    });
    Json(shown).into_response()
}

/// `GET /heartbeat/settings`: the owner's settings for every agent's heartbeat.
async fn settings(State(app): State<App>) -> Response {
    let desk = app.heartbeat.clone();
    match desk.ask(&app, |book| book.settings.clone()).await {
        Ok(settings) => shown(&settings),
        Err(unavailable) => ApiError::from(unavailable).into_response(),
    }
}

/// `POST /heartbeat/settings`: the settings are changed, all of what is named or nothing.
async fn change_settings(State(app): State<App>, bytes: Bytes) -> Response {
    let Some(said) = said(&bytes) else {
        return refuse(StatusCode::BAD_REQUEST, "bad json");
    };
    let desk = app.heartbeat.clone();
    let changed = desk.ask(&app, |book| {
        let changed = book.settings.changed(&Value::Object(said))?;
        book.settings = changed.clone();
        Ok::<Settings, String>(changed)
    });
    match changed.await {
        Ok(Ok(settings)) => {
            app.heartbeat.wake.notify_one();
            shown(&settings)
        }
        Ok(Err(why)) => refuse(StatusCode::BAD_REQUEST, &why),
        Err(unavailable) => ApiError::from(unavailable).into_response(),
    }
}

/// `POST /agent-heartbeat` with `{session, heartbeat_enabled}`: an agent's heartbeat is
/// turned on or off. Either way the agent is asked again at the owner's interval.
async fn switch(State(app): State<App>, bytes: Bytes) -> Response {
    let Some(said) = said(&bytes) else {
        return refuse(StatusCode::BAD_REQUEST, "bad json");
    };
    let session = match edge::body_text(&said, "session") {
        Ok(session) => session,
        Err(why) => return why.into_response(),
    };
    if session.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "session required");
    }
    let Some(enabled) = said.get("heartbeat_enabled") else {
        return refuse(StatusCode::BAD_REQUEST, "heartbeat_enabled required");
    };
    let Some(enabled) = enabled.as_bool() else {
        return refuse(StatusCode::BAD_REQUEST, "heartbeat_enabled must be boolean");
    };
    let amended = app
        .fleet
        .amend(session.to_string(), Amend::Heartbeat(enabled));
    let record = match amended.await {
        Ok(Ok(record)) => record,
        Ok(Err(_)) => return refuse(StatusCode::NOT_FOUND, "no such agent"),
        Err(unavailable) => return ApiError::from(unavailable).into_response(),
    };
    let desk = app.heartbeat.clone();
    let active = desk.ask(&app, |book| {
        let state = book.agents.entry(record.agent_id.clone()).or_default();
        state.was_active();
    });
    if let Err(unavailable) = active.await {
        return ApiError::from(unavailable).into_response();
    }
    app.heartbeat.wake.notify_one();
    let answer = json!({
        "ok": true,
        "session": session,
        "heartbeat_enabled": record.heartbeat_enabled,
    });
    Json(answer).into_response()
}

/// `GET /agent-heartbeat/status?session=`: an agent's cadence as it stands, and its last
/// answers to heartbeats.
async fn status(State(app): State<App>, Query(asked): Query<HashMap<String, String>>) -> Response {
    let session = asked.get("session").map_or("", |said| python::strip(said));
    let directory = app.fleet.directory();
    let Some(member) = directory.named(session) else {
        return refuse(StatusCode::NOT_FOUND, "no such agent");
    };
    let seen = seen(member).await;
    let now = seconds(app.clock.now_ms());
    let enabled = member.record.heartbeat_enabled;
    let agent_id = member.record.agent_id.clone();
    let desk = app.heartbeat.clone();
    let schedule = desk.ask(&app, |book| {
        let policy = book.settings.clone();
        let state = caught_up(book, &agent_id, &seen);
        let quiet_until = match seen.last_person_ms {
            0 => 0.0,
            last => seconds(last) + policy.interval_sec as f64,
        };
        rules::schedule(
            enabled,
            (&seen.latest, state),
            &policy,
            (now, quiet_until, false),
        )
    });
    match schedule.await {
        Ok(mut schedule) => {
            if let Some(next) = schedule["next_heartbeat_at"].as_i64() {
                let span = &app.config.heartbeat_active_hours;
                schedule["next_heartbeat_at"] =
                    json!(out_of_quiet(span, next, &TimeZone::system()));
            }
            let answer = json!({
                "ok": true,
                "session": session,
                "schedule": schedule,
                "history": seen.history,
            });
            Json(answer).into_response()
        }
        Err(unavailable) => ApiError::from(unavailable).into_response(),
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/heartbeat/settings", get(settings).post(change_settings))
        .route("/agent-heartbeat", post(switch))
        .route("/agent-heartbeat/status", get(status))
}
