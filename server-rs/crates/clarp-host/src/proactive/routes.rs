//! `GET`/`PUT /proactive-settings`, `POST /agent-proactive` and `GET`/`DELETE /proactive-audit`.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use clarp_kernel::python;
use serde_json::{Value, json};

use super::{CHANGED, Choice, ROSTER_KIND, Settings, Track, audit, ledger};
use crate::bound_privacy::LeftOut;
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
    let before = Settings::of(&app.fleet.directory());
    let mut settings = before.clone();
    settings
        .apply(&asked)
        .map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, &why))?;
    app.fleet.set(settings.changed_since(&before)).await?;
    let runtime = |set: &Settings| (set.provider.clone(), set.model.clone(), set.effort.clone());
    if runtime(&settings) != runtime(&before) {
        crate::janitors::changed(&app);
    }
    Ok(Json(tell_changed(&app, &settings)))
}

/// Tells every app the settings as they are now, and answers them.
fn tell_changed(app: &App, settings: &Settings) -> Value {
    let answer = told(app, settings);
    let mut event = answer.clone();
    event["type"] = json!(CHANGED);
    app.hub.publish(event, app.clock.now_ms());
    answer
}

/// The Deep janitors were set to something else by `PATCH /janitors/defaults`.
pub(crate) fn runtime_changed(app: &App) {
    tell_changed(app, &Settings::of(&app.fleet.directory()));
}

/// `POST /agent-proactive` with `session` and `second_thought` and/or `lingering`
/// (`default`, `on`, `off`): one agent's own choices. Refused for an agent proactive thinking
/// never reads (409 `not_eligible`).
pub(crate) async fn agent_set(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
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
    let route = "POST /agent-proactive";
    crate::controls::MutationCaller::changing(&app, &principal, &headers, &session, route).await?;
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

/// How many entries `GET /proactive-audit` answers unless it is asked for another number.
const AUDIT_PAGE: usize = 100;

fn owner_only() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "owner_only")
}

fn unavailable(why: &std::io::Error) -> ApiError {
    eprintln!("clarp-host: the proactive audit trail: {why}");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the audit trail is unavailable",
    )
}

/// `GET /proactive-audit?limit=100`: whether checks are being kept, and those that were, newest
/// first. What was kept stays readable after the owner turned it off, until it is cleared. An
/// agent reads it too (feature `agent_expanded_capabilities`), without the checks of an agent it
/// may not read.
pub(crate) async fn audit_get(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Extension(out): Extension<LeftOut>,
    Query(asked): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    if principal != Principal::Tools && !principal.connector_owner(&app) {
        return Err(owner_only());
    }
    let limit = asked
        .get("limit")
        .and_then(|word| word.trim().parse::<usize>().ok())
        .unwrap_or(AUDIT_PAGE)
        .clamp(1, audit::MOST_ENTRIES);
    let mut entries = audit::newest(&app.config.data_dir, audit::MOST_ENTRIES)
        .map_err(|why| unavailable(&why))?;
    // A sweep that tapped no chat names none, and its note may be about any of them.
    entries.retain(|entry| out.reads(&entry.session));
    entries.truncate(limit);
    // Nor are a sweep's steps of one chat alone, whichever it tapped.
    if !out.reads("") {
        for entry in &mut entries {
            if entry.track == Track::Lingering.word() {
                entry.steps.clear();
                entry.steps_left_out = 0;
            }
        }
    }
    Ok(Json(json!({
        "audit_log": Settings::of(&app.fleet.directory()).audit_log,
        "entries": entries,
    })))
}

/// `DELETE /proactive-audit`: the owner, or an agent in its own name, has every entry forgotten;
/// the switch stays as it is.
pub(crate) async fn audit_clear(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let owner = principal.connector_owner(&app);
    let what = "DELETE /proactive-audit";
    crate::controls::owner_or_agent(&app, &principal, &headers, what, owner, owner_only).await?;
    audit::clear(&app.config.data_dir).map_err(|why| unavailable(&why))?;
    Ok(Json(json!({ "ok": true })))
}
