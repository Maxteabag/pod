//! Whether a model thinks along: the owner's setting for every agent, and what they chose for one
//! of them (`GET` and `POST /call-thinking/settings`). It is off until they switch it on.
use crate::edge::{ApiError, App, Principal};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use clarp_kernel::call_thinking::{self as rules, Mode};
use serde_json::{Map, Value, json};

const CHANGED: &str = "call_thinking.settings";
const SWITCHED_OFF: &str = "it was switched off in the settings";

/// What the owner chose for this agent.
pub(super) fn mode_of(app: &App, agent_id: &str) -> Mode {
    let directory = app.fleet.directory();
    let kept = |key: &str| directory.setting(key);
    rules::own(kept, agent_id).unwrap_or_else(|| rules::for_all(kept))
}

fn told(app: &App) -> Value {
    let directory = app.fleet.directory();
    let kept = |key: &str| directory.setting(key);
    let agents: Map<String, Value> = (directory.members.iter())
        .filter_map(|member| {
            let own = rules::own(kept, &member.record.agent_id)?;
            Some((member.record.session.clone(), json!(own)))
        })
        .collect();
    json!({"mode": rules::for_all(kept), "agents": agents})
}

pub(super) async fn get(State(app): State<App>) -> Json<Value> {
    Json(told(&app))
}

/// `{"mode"}` for every agent, or `{"session", "mode"}` for one, where `null` has it follow the
/// others again.
pub(super) async fn set(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    caller: Option<Extension<crate::edge::ToolCaller>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if principal.is_agent_request(&headers) {
        let who = crate::edge::format_agent_caller(caller.as_deref());
        eprintln!("clarp-host: agent request: POST /call-thinking/settings ({who})");
    }
    let bad = |why: &str| ApiError::new(StatusCode::BAD_REQUEST, why);
    let asked = serde_json::from_slice::<Value>(&body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| bad("bad json"))?;
    let mode = match asked.get("mode") {
        Some(Value::Null) => None,
        Some(Value::String(word)) => {
            Some(Mode::named(word).ok_or_else(|| bad(rules::NOT_A_VALUE))?)
        }
        _ => return Err(bad(rules::NOT_A_VALUE)),
    };
    let key = match &asked["session"] {
        Value::Null if mode.is_none() => return Err(bad(rules::NOT_A_VALUE)),
        Value::Null => rules::KEY.to_owned(),
        Value::String(session) => {
            let member = app.member(session.trim());
            let member =
                member.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such agent"))?;
            rules::agent_key(&member.record.agent_id)
        }
        _ => return Err(bad("session must be the name of an agent's session")),
    };
    let before = told(&app);
    let kept = mode.map_or("", Mode::name).to_owned();
    app.fleet.set(vec![(key, kept)]).await?;
    let now = told(&app);
    if now != before {
        let mut event = now.clone();
        event["type"] = json!(CHANGED);
        app.hub.publish(event, app.clock.now_ms());
        app.mouth.thinkers.end_where(SWITCHED_OFF, |call| {
            mode_of(&app, &call.agent_id) == Mode::Off
        });
    }
    Ok(Json(now))
}
