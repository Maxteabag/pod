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

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scope {
    #[default]
    Call,
    VoiceMessage,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Self::Call => rules::KEY,
            Self::VoiceMessage => "voice_message_thinking.mode",
        }
    }

    fn agent_key(self, agent: &str) -> String {
        match self {
            Self::Call => rules::agent_key(agent),
            Self::VoiceMessage => format!("voice_message_thinking.agent.{agent}"),
        }
    }

    pub fn mode_of(self, app: &App, agent_id: &str) -> Mode {
        let directory = app.fleet.directory();
        let read = |key: &str| directory.setting(key).and_then(Mode::named);
        read(&self.agent_key(agent_id))
            .or_else(|| read(self.key()))
            .unwrap_or_default()
    }
}

fn told(app: &App) -> Value {
    let directory = app.fleet.directory();
    let read = |key: &str| directory.setting(key).and_then(Mode::named);
    let choices = |scope: Scope| {
        let agents: Map<String, Value> = directory
            .members
            .iter()
            .filter_map(|member| {
                let own = read(&scope.agent_key(&member.record.agent_id))?;
                Some((member.record.session.clone(), json!(own)))
            })
            .collect();
        json!({"mode": read(scope.key()).unwrap_or_default(), "agents": agents})
    };
    let mut settings = choices(Scope::Call);
    settings["voice_message"] = choices(Scope::VoiceMessage);
    settings["recordings"] = json!(crate::features::package_control::recording_thinking(app));
    settings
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
    // A Host from before these scopes rejects the new shape. It must never
    // mistake an opt-in to dictation for an opt-in to calls.
    let field = if asked.get("scope").is_some() {
        "scoped_mode"
    } else {
        "mode"
    };
    let mode = match asked.get(field) {
        Some(Value::Null) => None,
        Some(Value::String(word)) => {
            Some(Mode::named(word).ok_or_else(|| bad(rules::NOT_A_VALUE))?)
        }
        _ => return Err(bad(rules::NOT_A_VALUE)),
    };
    let before = told(&app);
    if asked["scope"] == "recordings" {
        if !asked["session"].is_null() {
            return Err(bad("recordings have no agent override"));
        }
        let enabled = mode.ok_or_else(|| bad(rules::NOT_A_VALUE))? != Mode::Off;
        crate::features::package_control::set_recording_thinking(
            &app, &principal, &headers, enabled,
        )
        .await?;
    } else {
        let scope = match asked.get("scope") {
            None => Scope::Call,
            Some(value) => serde_json::from_value::<Scope>(value.clone())
                .map_err(|_| bad("unknown thinking scope"))?,
        };
        let key = match &asked["session"] {
            Value::Null if mode.is_none() => return Err(bad(rules::NOT_A_VALUE)),
            Value::Null => scope.key().to_owned(),
            Value::String(session) => {
                let member = app.member(session.trim());
                let member =
                    member.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such agent"))?;
                scope.agent_key(&member.record.agent_id)
            }
            _ => return Err(bad("session must be the name of an agent's session")),
        };
        let kept = mode.map_or("", Mode::name).to_owned();
        app.fleet.set(vec![(key, kept)]).await?;
    }
    let now = told(&app);
    if now != before {
        let mut event = now.clone();
        event["type"] = json!(CHANGED);
        app.hub.publish(event, app.clock.now_ms());
        app.mouth.thinkers.end_where(SWITCHED_OFF, |call| {
            call.whose.scope().mode_of(&app, &call.agent_id) == Mode::Off
        });
    }
    Ok(Json(now))
}
