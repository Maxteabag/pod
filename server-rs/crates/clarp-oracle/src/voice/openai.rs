//! Settings shared by the Oracle voice picker and GPT-Live session builders.
use serde_json::{Map, Value, json};

pub const VOICES: [&str; 39] = [
    "marin",
    "aabha",
    "bailin",
    "beacon",
    "bossa",
    "brise",
    "calandria",
    "cinder",
    "compas",
    "delta",
    "destello",
    "flitz",
    "gleam",
    "halo",
    "harema",
    "hornero",
    "juni",
    "lino",
    "luciernaga",
    "meridian",
    "nader",
    "nira",
    "noeul",
    "nuri",
    "orkun",
    "pearl",
    "quartz",
    "ripple",
    "sandeul",
    "senda",
    "shida",
    "sillage",
    "stone",
    "tanyang",
    "tempo",
    "vesper",
    "willow",
    "yaz",
    "yomna",
];

const FIELDS: [&str; 5] = [
    "voice",
    "speech_eagerness",
    "standby_idle_timeout_s",
    "standby_vad_threshold",
    "store_sessions",
];

fn value(field: &str, input: &Value) -> Option<Value> {
    match field {
        "voice" => {
            let name = input.as_str()?.trim().to_ascii_lowercase();
            VOICES.contains(&name.as_str()).then(|| json!(name))
        }
        "speech_eagerness" => {
            matches!(input.as_str(), Some("low" | "medium" | "high")).then(|| input.clone())
        }
        "standby_idle_timeout_s" => (input.is_null()
            || input
                .as_u64()
                .is_some_and(|seconds| (5..=60).contains(&seconds)))
        .then(|| input.clone()),
        "standby_vad_threshold" => input
            .as_f64()
            .filter(|threshold| (0.0..=1.0).contains(threshold))
            .map(|threshold| json!(threshold)),
        "store_sessions" => input.as_bool().map(|store| json!(store)),
        _ => None,
    }
}

/// Validate before writing any setting. Absence preserves a value and null clears the timeout.
pub fn patch(input: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    FIELDS
        .into_iter()
        .filter_map(|field| {
            let input = input.get(field)?;
            Some(
                value(field, input)
                    .map(|valid| (field.to_owned(), valid))
                    .ok_or(field),
            )
        })
        .collect()
}

pub fn settings(saved: &Value, model: &str) -> Value {
    let mut choice = json!({
        "model": model,
        "models": ["gpt-live-1.2", "gpt-live-1.1", "gpt-live-1"],
        "voice": VOICES[0],
        "voices": VOICES.as_slice(),
        "speech_eagerness": "medium",
        "standby_idle_timeout_s": null,
        "standby_vad_threshold": 0.5,
        "store_sessions": false,
    });
    for field in FIELDS {
        if let Some(valid) = value(field, &saved[field]) {
            choice[field] = valid;
        }
    }
    choice
}

pub fn configure_session(session: &mut Value, settings: &Value, webrtc: bool) {
    if webrtc {
        session["audio"] = json!({"output": {"voice": settings["voice"]}});
    } else if session["model"] == "gpt-live-1.2" {
        session["audio"]["output"]["voice"] = settings["voice"].clone();
    }
    if session["model"] != "gpt-live-1.2" {
        return;
    }
    session["speech_eagerness"] = settings["speech_eagerness"].clone();
    session["delegation"]["acknowledgement_delay_ms"] = json!(800);
    if webrtc {
        if !settings["standby_idle_timeout_s"].is_null() {
            session["wake_policy"] = json!({
                "type": "speech", "vad_threshold": settings["standby_vad_threshold"],
            });
            session["idle_timeout_s"] = settings["standby_idle_timeout_s"].clone();
        }
        if settings["store_sessions"] == true {
            session["store"] = json!(true);
        }
    }
}
