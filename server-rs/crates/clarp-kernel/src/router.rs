//! Pure routing primitives for Pod's Stateless Frontier Message Delegator.
//!
//! Keeps only deterministic settings, JSON extraction, provider name resolution,
//! request identity, and voice-phrase metadata used by the Host's speech routes.

use serde_json::{Map, Value, json};

use crate::janitors::book::{Book as Janitors, World};
use crate::janitors::option_values;
use crate::{janitors, python};

pub mod phrases;

/// Legacy threshold field kept in `Settings` for `/orchestrator/settings` wire compatibility.
pub const HIGH_CONFIDENCE: f64 = 0.78;
/// Default provider, model, effort, timeout, and voice of an unset delegator.
pub const DEFAULT_PROVIDER: &str = "openai";
pub const DEFAULT_MODEL: &str = "";
pub const DEFAULT_EFFORT: &str = "";
pub const DEFAULT_TIMEOUT_MS: i64 = 30_000;
pub const DEFAULT_VOICE: &str = "79f8b5fb-2cc8-479a-80df-29f7a7cf1a3e";
/// Built-in janitor role id and its wire-compatible option keys.
pub const JOB: &str = "message-delegator";
pub const POLICY: [&str; 5] = [
    "fallback_only",
    "hands_free_only",
    "confidence_threshold",
    "timeout_ms",
    "voice_id",
];

/// Ignored decision kind label used to filter `ignored_decisions` in `/orchestrator/settings`.
pub const IGNORED: &str = "ignored";

/// Stable message returned when a model answer contains no JSON object.
pub const NOT_JSON: &str = "the model's answer was not JSON (JSONDecodeError)";

/// How the message delegator is configured via the `message-delegator` janitor.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub hands_free_only: bool,
    pub fallback_only: bool,
    pub confidence_threshold: f64,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub timeout_ms: i64,
    pub voice_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            hands_free_only: true,
            fallback_only: true,
            confidence_threshold: HIGH_CONFIDENCE,
            provider: DEFAULT_PROVIDER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            effort: DEFAULT_EFFORT.to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            voice_id: DEFAULT_VOICE.to_string(),
        }
    }
}

impl Settings {
    /// Wire representation returned by `GET /orchestrator/settings`.
    pub fn shown(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "hands_free_only": self.hands_free_only,
            "fallback_only": self.fallback_only,
            "confidence_threshold": self.confidence_threshold,
            "provider": self.provider,
            "model": self.model,
            "effort": self.effort,
            "timeout_ms": self.timeout_ms,
            "voice_id": self.voice_id,
        })
    }
}

/// Whether a message should be evaluated by the delegator.
pub fn should_run(settings: &Settings, hands_free: bool, fallback_request: bool) -> bool {
    settings.enabled
        && (hands_free || !settings.hands_free_only)
        && (fallback_request || !settings.fallback_only)
}

/// Reads the delegator's current [`Settings`] from the `message-delegator` janitor.
pub fn settings(janitors: &Janitors, world: &dyn World) -> Option<Settings> {
    let own = janitors
        .builtins
        .iter()
        .find(|(_, role)| role.as_str() == JOB);
    let (id, _) = own?;
    let config = janitors.configs.get(id)?;
    let agent = world.agent(id)?;
    let provider = config
        .execution
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let raw_options = Value::Object(config.options.clone());
    let options = option_values(JOB, Some(&raw_options)).unwrap_or_default();
    let unset = Settings::default();
    let yes = |key: &str, or: bool| options.get(key).and_then(Value::as_bool).unwrap_or(or);
    let voice = options.get("voice_id").and_then(Value::as_str);
    let bar = options.get("confidence_threshold").and_then(Value::as_f64);
    let time = options.get("timeout_ms").and_then(Value::as_i64);
    Some(Settings {
        enabled: config.enabled,
        hands_free_only: yes("hands_free_only", unset.hands_free_only),
        fallback_only: yes("fallback_only", unset.fallback_only),
        confidence_threshold: bar.unwrap_or(unset.confidence_threshold),
        provider: provider.to_string(),
        model: agent.model,
        effort: agent.effort,
        timeout_ms: time.unwrap_or(unset.timeout_ms),
        voice_id: voice.map_or(unset.voice_id, str::to_string),
    })
}

/// Stable request id for a delegated utterance.
pub fn request_id(client_id: Option<&str>, trace_id: &str) -> Value {
    let raw = client_id
        .map(python::strip)
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| python::strip(trace_id));
    json!(format!("route:{raw}"))
}

/// Extracts the JSON object from a model answer (plain JSON, fenced ```json, or braced).
pub fn extract_json(text: &str) -> Result<Map<String, Value>, String> {
    let mut text = python::strip(text);
    if text.is_empty() {
        return Err("empty model response".to_string());
    }
    if let Some(fenced) = text.strip_prefix("```") {
        let named = fenced
            .get(..4)
            .is_some_and(|word| word.eq_ignore_ascii_case("json"));
        let fenced = if named { &fenced[4..] } else { fenced };
        let fenced = python::strip(fenced);
        text = python::strip(fenced.strip_suffix("```").unwrap_or(fenced));
    }
    let read = match serde_json::from_str::<Value>(text) {
        Ok(read) => read,
        Err(_) => {
            let braces = text.find('{').zip(text.rfind('}'));
            let inner = braces
                .filter(|(first, last)| first < last)
                .map(|(first, last)| &text[first..=last]);
            inner
                .and_then(|inner| serde_json::from_str::<Value>(inner).ok())
                .ok_or_else(|| NOT_JSON.to_string())?
        }
    };
    match read {
        Value::Object(fields) => Ok(fields),
        _ => Err("orchestrator response must be a JSON object".to_string()),
    }
}

/// Canonical provider name recognized by `/orchestrator/settings`.
pub fn provider(raw: Option<&str>) -> String {
    let name = python::strip(raw.unwrap_or_default()).to_lowercase();
    match name.as_str() {
        "openai" | "gpt" => "openai".to_string(),
        "typesafe" | "jev" => "typesafe".to_string(),
        "claude-code" => "claude".to_string(),
        _ => janitors::tool_named(&name).map_or(name, str::to_string),
    }
}
