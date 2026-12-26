//! Transcription settings keys, normalization, and validation rules for
//! `GET`/`POST /transcription-providers`.

use serde_json::{Map, Value, json};

/// Fleet settings key for the default transcription engine.
pub const ENGINE_KEY: &str = "transcription.engine";
/// Fleet settings key for the turn-taking strategy (`native` or `provider`).
pub const TURN_TAKING_KEY: &str = "transcription.turn_taking";
/// Fleet settings key for the long-form audio fallback model.
pub const LONG_FORM_MODEL_KEY: &str = "transcription.long_form_model";
/// Fleet settings key for the long-form audio duration threshold (seconds).
pub const LONG_FORM_THRESHOLD_KEY: &str = "transcription.long_form_threshold_sec";
/// Fleet settings key for retaining diagnostic transcription audio clips.
pub const RETAIN_AUDIO_KEY: &str = "transcription.retain_audio";
/// Fleet settings key for enabling Gemini Live streaming transcription.
pub const LIVE_STREAMING_KEY: &str = "transcription.live_streaming";
/// Fleet settings key for the engine `/transcribe/live` streams to first (empty: the default).
pub const LIVE_ENGINE_KEY: &str = "transcription.live_streaming_engine";

/// The engines `/transcribe/live` can stream to, in the order one is chosen when the owner
/// chose none, with the provider whose key each needs and its name in an app.
pub const LIVE_ENGINES: [(&str, &str, &str); 2] = [
    (
        crate::routing::GEMINI_TRANSCRIBE_LIVE,
        "gemini",
        "Gemini Transcribe Live 1",
    ),
    (
        crate::routing::SCRIBE_V3_LIVE,
        "elevenlabs",
        "ElevenLabs Scribe v3 Live",
    ),
];

/// Default long-form threshold when unset or invalid (30 seconds).
pub const DEFAULT_LONG_FORM_THRESHOLD_SEC: i64 = 30;
/// Minimum allowed long-form threshold (seconds).
pub const LONG_FORM_MIN_SEC: i64 = 1;
/// Maximum allowed long-form threshold (seconds).
pub const LONG_FORM_MAX_SEC: i64 = 3600;
/// WebSocket path advertised for streaming STT.
pub const STREAM_PATH: &str = "/stt/stream";
/// WebSocket path advertised for Gemini Live streaming transcription.
pub const LIVE_STREAMING_PATH: &str = "/transcribe/live";

/// Resolves the Host's default transcription engine from stored settings or startup fallback.
pub fn resolve_default_engine(setting: Option<&str>, startup_fallback: &str) -> String {
    setting
        .map(str::trim)
        .filter(|engine| !engine.is_empty())
        .unwrap_or(startup_fallback)
        .to_string()
}

/// Resolves the turn-taking strategy (`"provider"` if explicitly set, otherwise `"native"`).
pub fn resolve_turn_taking(setting: Option<&str>) -> &'static str {
    match setting {
        Some("provider") => "provider",
        _ => "native",
    }
}

/// Parses and clamps the stored long-form threshold to `[LONG_FORM_MIN_SEC, LONG_FORM_MAX_SEC]`.
pub fn clamp_long_form_threshold(setting: Option<&str>) -> i64 {
    let parsed = setting.and_then(|raw| {
        let trimmed = raw.trim();
        let (neg, digits) = match trimmed.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
        };
        if digits.is_empty() {
            return None;
        }
        let mut value = 0_i128;
        let mut after_digit = false;
        let mut count = 0_usize;
        for ch in digits.chars() {
            if ch == '_' && after_digit {
                after_digit = false;
                continue;
            }
            let d = ch.to_digit(10)?;
            count += 1;
            after_digit = true;
            value = value.checked_mul(10)?.checked_add(i128::from(d))?;
        }
        if count == 0 || !after_digit {
            return None;
        }
        Some(if neg { -value } else { value })
    });
    parsed
        .unwrap_or(i128::from(DEFAULT_LONG_FORM_THRESHOLD_SEC))
        .clamp(i128::from(LONG_FORM_MIN_SEC), i128::from(LONG_FORM_MAX_SEC)) as i64
}

/// Parses a `POST /transcription-providers` JSON request body (an empty body is an empty save).
pub fn parse_settings_body(body: &[u8]) -> Result<Map<String, Value>, &'static str> {
    if body.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err("bad json"),
    }
}

/// Validates an optional `engine` field from a settings update request.
pub fn validate_engine_choice(
    raw: Option<&str>,
    is_unknown_engine: impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    let engine = if trimmed.is_empty() { "local" } else { trimmed };
    if engine != "local" && is_unknown_engine(engine) {
        return Err(format!("unknown transcription engine: {engine}"));
    }
    Ok(Some(engine.to_string()))
}

/// Validates an optional `turn_taking` field from a settings update request.
pub fn validate_turn_taking(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    let strategy = if trimmed.is_empty() {
        "native"
    } else {
        trimmed
    };
    if !matches!(strategy, "native" | "provider") {
        return Err(format!("unknown turn-taking strategy: {strategy}"));
    }
    Ok(Some(strategy.to_string()))
}

/// Validates an optional `retain_audio` boolean field.
pub fn validate_retain_audio(value: Option<&Value>) -> Result<Option<bool>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err("retain_audio must be boolean"),
    }
}

/// Validates an optional `live_streaming` boolean field.
pub fn validate_live_streaming(value: Option<&Value>) -> Result<Option<bool>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err("live_streaming must be boolean"),
    }
}

/// Resolves whether live streaming transcription is enabled.
/// Defaults to `true` when `supported` is `true` and the setting is unset.
pub fn resolve_live_streaming(setting: Option<&str>, supported: bool) -> bool {
    if !supported {
        return false;
    }
    !matches!(
        setting
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("false" | "0" | "no" | "off")
    )
}

/// Validates an optional `live_streaming_engine` field: one of [`LIVE_ENGINES`], or `""` /
/// `"auto"` for the default. `Some("")` clears the owner's choice.
pub fn validate_live_engine(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(engine) = value.as_str().map(str::trim) else {
        return Err("live_streaming_engine must be a string".to_string());
    };
    if matches!(engine, "" | "auto") {
        return Ok(Some(String::new()));
    }
    if LIVE_ENGINES.iter().any(|(id, _, _)| *id == engine) {
        return Ok(Some(engine.to_string()));
    }
    Err(format!("unknown live streaming engine: {engine}"))
}

/// The live engines a stream is tried with, in order: the one the owner chose when it can
/// be used, else the first of [`LIVE_ENGINES`] that can, then every other one that can, as
/// the fallback when the first fails to connect. `usable` is asked with an engine's
/// provider (`gemini`, `elevenlabs`). Empty: no live engine can be used.
pub fn live_engine_order(
    setting: Option<&str>,
    usable: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    let mut order: Vec<&'static str> = LIVE_ENGINES
        .iter()
        .filter(|(_, provider, _)| usable(provider))
        .map(|(id, _, _)| *id)
        .collect();
    let chosen = setting.map(str::trim).unwrap_or("");
    if let Some(at) = order.iter().position(|id| *id == chosen) {
        let first = order.remove(at);
        order.insert(0, first);
    }
    order
}

/// Validates an optional `long_form_model` string field.
pub fn validate_long_form_model(
    value: Option<&Value>,
    is_unknown_engine: impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(model)) => {
            let trimmed = model.trim();
            if !trimmed.is_empty() && is_unknown_engine(trimmed) {
                return Err(format!("unknown transcription engine: {trimmed}"));
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => Err("long_form_model must be a string".to_string()),
    }
}

/// Validates an optional `long_form_threshold_sec` integer field in `[1, 3600]`.
pub fn validate_long_form_threshold(value: Option<&Value>) -> Result<Option<i64>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::Number(seconds)) if seconds.is_i64() || seconds.is_u64() => {
            let Some(secs) = seconds
                .as_i64()
                .filter(|s| (LONG_FORM_MIN_SEC..=LONG_FORM_MAX_SEC).contains(s))
            else {
                return Err("long_form_threshold_sec must be between 1 and 3600");
            };
            Ok(Some(secs))
        }
        Some(_) => Err("long_form_threshold_sec must be an integer"),
    }
}

/// Enforces that `turn_taking == "provider"` is only accepted when the effective engine detects turns.
pub fn validate_provider_turn_taking(
    turn_taking: &str,
    engine_detects_turns: bool,
) -> Result<(), &'static str> {
    if turn_taking == "provider" && !engine_detects_turns {
        return Err("provider-owned turn taking needs an engine that detects turns");
    }
    Ok(())
}

/// Wire array for `turn_taking_options` in `GET /transcription-providers`.
pub fn turn_taking_options_wire(provider_detects_turns: bool) -> Value {
    json!([
        { "id": "native", "name": "Native (on-device VAD + Smart Turn)", "available": true },
        { "id": "provider", "name": "Provider-owned end of turn", "available": provider_detects_turns },
    ])
}
