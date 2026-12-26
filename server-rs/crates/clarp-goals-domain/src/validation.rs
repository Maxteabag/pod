//! Goal route request parsing and native-goal validation.

use serde_json::{Map, Value, json};

/// Default ledger page limit when not supplied by a caller.
pub const DEFAULT_LEDGER_LIMIT: i128 = 200;

/// Maximum ledger page size accepted by `/goal-ledger`.
pub const MAX_LEDGER_LIMIT: i128 = 500;

/// Validates a non-empty `session` query parameter for `/task-plan` and `/task-plans`.
pub fn validate_session_query(raw: Option<&str>) -> Result<&str, &'static str> {
    match raw.map(str::trim) {
        Some(session) if !session.is_empty() => Ok(session),
        _ => Err("session required"),
    }
}

/// Extracts a string field from a JSON object as `/task-plan/action` reads it:
/// strings pass through, `null`/`false`/missing become empty, other JSON values stringify.
pub fn extract_plan_field(data: &Map<String, Value>, key: &str) -> String {
    match data.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null | Value::Bool(false)) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Parsed `/task-plan/action` request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanActionRequest {
    pub plan_id: String,
    pub revision: i64,
    pub action: String,
    pub data: Value,
}

/// Errors produced when parsing `/task-plan/action` JSON payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanRequestError {
    BadRequest(&'static str),
    Conflict(&'static str),
}

/// Parses and validates a `/task-plan/action` JSON body.
pub fn parse_plan_action_request(body: &[u8]) -> Result<PlanActionRequest, PlanRequestError> {
    let given: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).unwrap_or(Value::Null)
    };
    let Some(given) = given.as_object() else {
        return Err(PlanRequestError::BadRequest("bad json"));
    };
    let plan_id = extract_plan_field(given, "plan_id");
    let Some(revision) = given.get("revision").and_then(Value::as_i64) else {
        return Err(PlanRequestError::Conflict("revision required"));
    };
    let action = extract_plan_field(given, "action");
    let data = given.get("data").cloned().unwrap_or(Value::Null);
    Ok(PlanActionRequest {
        plan_id,
        revision,
        action,
        data,
    })
}

/// Parses an optional document revision query parameter with Python-compatible error wording.
pub fn parse_document_revision(raw: Option<&str>) -> Result<Option<i64>, String> {
    match raw {
        None => Ok(None),
        Some(text) => text
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("invalid literal for int() with base 10: '{text}'")),
    }
}

/// Clamps a `/goal-ledger` page limit into `[1, 500]`.
pub fn clamp_ledger_limit(limit: i128) -> usize {
    limit.clamp(1, MAX_LEDGER_LIMIT) as usize
}

/// Validation errors for native goal route requests (`/agent-goal*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeGoalError {
    BadRequest(String),
    NotImplemented(String),
}

/// Validates backend and session preconditions for a native goal control action.
pub fn validate_native_goal_action(
    session: &str,
    objective: &str,
    is_start: bool,
    backend: &str,
    backend_label: &str,
    has_backend_session: bool,
) -> Result<(), NativeGoalError> {
    if session.is_empty() {
        return Err(NativeGoalError::BadRequest("session required".into()));
    }
    if is_start && objective.is_empty() {
        return Err(NativeGoalError::BadRequest("objective required".into()));
    }
    if backend != "codex" {
        return Err(NativeGoalError::NotImplemented(format!(
            "{backend_label} has no goal control Clarp can drive yet."
        )));
    }
    if !has_backend_session {
        return Err(NativeGoalError::BadRequest(
            "Send the agent a message first; a goal needs a conversation to run in.".into(),
        ));
    }
    Ok(())
}
