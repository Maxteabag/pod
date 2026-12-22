//! Pure live-provider discovery parsers, remote catalogue validation, and 3-tier catalogue
//! layering (`live` > `remote_catalogue` > `static_fallback`).
//!
//! Nothing here performs network or disk I/O: the Host feeds HTTP/ACP payloads and cached
//! JSON blobs into these functions so all parsing and precedence logic stays deterministic
//! and unit-testable.

use std::collections::BTreeSet;

use clarp_kernel::python;
use serde_json::{Map, Value, json};

use crate::catalogue::{Found, acp_card, claude_takes, declared, model, seen_models, source, word};

/// Maximum accepted size of a fetched remote `catalogue.json` (512 KiB).
pub const REMOTE_CATALOGUE_MAX_BYTES: usize = 512 * 1024;

/// Additional discovery evidence layered on top of a tool's local probe and bundled catalogue.
#[derive(Debug, Clone, Default)]
pub struct Discovery<'a> {
    /// Models discovered via a live provider API or ACP session probe (e.g. Anthropic
    /// `/v1/models` or `agy acp` `availableModels`).
    pub live_models: &'a [Value],
    /// Provider-level source `(kind, detail)` when `live_models` were observed and the
    /// primary `Found::models` probe returned nothing.
    pub live_source: Option<(&'a str, &'a str)>,
    /// Strictly validated cached remote `catalogue.json` root object.
    pub remote_catalogue: Option<&'a Value>,
    /// Freshness label for `remote_catalogue` (`"fresh"` within TTL, `"stale"` otherwise).
    pub remote_freshness: &'a str,
}

/// Parses Anthropic `GET https://api.anthropic.com/v1/models` JSON payloads.
///
/// Extracts `data[].id` and `data[].display_name` for valid `claude-*` models, assigning
/// `supported_efforts` from `efforts` (or Claude's standard effort list when absent) and
/// tagging every entry with `source: { kind: "api_probe", detail: "anthropic /v1/models", ... }`.
pub fn anthropic_api_models(body: &str, efforts: &Value, observed_at: &str) -> Vec<Value> {
    let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(Value::Array(items)) = payload.get("data") else {
        return Vec::new();
    };
    let efforts = if efforts.as_array().is_some_and(|list| !list.is_empty()) {
        efforts.clone()
    } else {
        json!(["low", "medium", "high", "xhigh", "max"])
    };
    let from = source("api_probe", "anthropic /v1/models", observed_at, "fresh");
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let Value::Object(item) = item else {
            continue;
        };
        let Some(id) = item.get("id").and_then(word) else {
            continue;
        };
        if id.is_empty() || !claude_takes(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(word)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        out.push(model(id, label, Value::Null, efforts.clone(), &from));
    }
    out
}

/// Parses live Antigravity models returned by an ACP `session/new` result.
///
/// Prefers `models.availableModels` (`[{ "modelId", "name" }]`) when present and non-empty,
/// falling back to `configOptions` (category `"model"` via `clarp_acp::schema`). Each row is
/// tagged as a `cli_probe` (`agy acp availableModels`) so policy validation and picker UI
/// recognize it as live observed evidence.
pub fn agy_acp_models(session_new_result: &Value, observed_at: &str) -> Vec<Value> {
    let from = source("cli_probe", "agy acp availableModels", observed_at, "fresh");
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();

    if let Some(available) = session_new_result
        .get("models")
        .and_then(|models| models.get("availableModels"))
        .and_then(Value::as_array)
    {
        for offer in available {
            let Some(id) = offer.get("modelId").and_then(word) else {
                continue;
            };
            if id.is_empty() || !seen.insert(id.to_string()) {
                continue;
            }
            let label = offer
                .get("name")
                .and_then(word)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            out.push(model(id, label, Value::Null, Value::Null, &from));
        }
    }

    if !out.is_empty() {
        return out;
    }

    if let Some(options) = session_new_result.get("configOptions")
        && let Some(model_opt) = clarp_acp::schema::option(options, "model")
    {
        for (value, name) in clarp_acp::schema::offered(model_opt) {
            let id = python::strip(&value);
            if id.is_empty() || !seen.insert(id.to_string()) {
                continue;
            }
            let label = python::strip(&name);
            let label = if label.is_empty() { id } else { label };
            out.push(model(id, label, Value::Null, Value::Null, &from));
        }
    }

    out
}

/// Strictly validates a fetched remote `catalogue.json` document before persisting or layering.
///
/// Rejects oversized payloads, non-objects, documents missing core `claude` / `codex` entries,
/// or any provider entry whose `shown` object or `models` array is malformed.
pub fn validate_remote_catalogue(raw: &str) -> Option<Value> {
    if raw.is_empty() || raw.len() > REMOTE_CATALOGUE_MAX_BYTES {
        return None;
    }
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let root = parsed.as_object()?;
    if !root.contains_key("claude") || !root.contains_key("codex") {
        return None;
    }
    for entry in root.values() {
        let obj = entry.as_object()?;
        if !obj.get("shown").is_some_and(Value::is_object) {
            return None;
        }
        let models = obj.get("models").and_then(Value::as_array)?;
        for row in models {
            let id = row.get("id").and_then(Value::as_str).map(python::strip)?;
            if id.is_empty() {
                return None;
            }
        }
    }
    Some(parsed)
}

/// Resolves a tool's remote catalogue entry (applying `acp_card` for `agy-acp`).
fn remote_declared(tool: &str, remote: &Value) -> Option<Value> {
    if tool == crate::agy_acp::ID {
        let agy = remote.get("agy")?;
        return agy.is_object().then(|| acp_card(agy));
    }
    if tool == crate::gateway::ID {
        return None;
    }
    remote.get(tool).filter(|card| card.is_object()).cloned()
}

/// Builds a tool's catalogue row with 3-tier layering:
/// 1. Live CLI/API probes (`Found::models` + `Discovery::live_models`)
/// 2. Validated cached remote `catalogue.json` (`remote_catalogue`)
/// 3. Compiled-in bundled `catalogue.json` (`static_fallback`)
///
/// When `discovery` is `Discovery::default()`, this produces the exact byte-for-byte output of
/// [`crate::catalogue::row`].
pub fn row_with_discovery(
    tool: &str,
    found: &Found,
    discovery: &Discovery,
    observed_at: &str,
) -> Value {
    let declared = declared(tool);
    let Some(shown) = declared["shown"].as_object() else {
        return json!({});
    };
    let asked = &declared["asked"];
    let not_seen = |detail: &str| source("not_observed", detail, observed_at, "unknown");
    let (version, version_source) = match found.program {
        None => (
            Value::Null,
            not_seen(&format!("{tool} executable unavailable")),
        ),
        Some(program) => {
            let detail = format!("{program} --version");
            let said = found.version.filter(|said| said.exit == 0).map(|said| {
                let all = if said.out.is_empty() {
                    said.err
                } else {
                    said.out
                };
                let lines = python::splitlines(python::strip(all));
                let line = lines.first().copied().unwrap_or_default();
                python::first(python::strip(line), 200).to_string()
            });
            match said {
                Some(version) if !version.is_empty() => (
                    json!(version),
                    source("cli_probe", &detail, observed_at, "fresh"),
                ),
                _ => (Value::Null, not_seen(&detail)),
            }
        }
    };
    let installed = found.program.is_some();
    let said = found.models.filter(|_| installed);
    let mut models = seen_models(tool, &declared, said, observed_at);
    let primary_seen = !models.is_empty();

    let mut listed: BTreeSet<String> = models
        .iter()
        .filter_map(|item| item["id"].as_str().map(str::to_string))
        .collect();

    // Layer 1b: live provider API / ACP probe results merged cleanly above fallback layers.
    let mut live_added = false;
    if installed {
        for item in discovery.live_models {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !id.is_empty() && listed.insert(id.to_string()) {
                models.push(item.clone());
                live_added = true;
            }
        }
    }
    let seen = primary_seen || live_added;

    // Layer 2: validated cached remote catalogue.json.
    let mut remote_added = false;
    let remote_freshness = if discovery.remote_freshness.is_empty() {
        "fresh"
    } else {
        discovery.remote_freshness
    };
    let remote_source = source(
        "remote_catalogue",
        "cached remote catalog",
        observed_at,
        remote_freshness,
    );
    if (!seen || asked["known_too"] == true)
        && let Some(remote_root) = discovery.remote_catalogue
        && let Some(remote_card) = remote_declared(tool, remote_root)
    {
        for known in remote_card["models"].as_array().into_iter().flatten() {
            let id = known["id"].as_str().unwrap_or_default();
            if !id.is_empty() && listed.insert(id.to_string()) {
                let label = known["label"].as_str().unwrap_or(id);
                let default = known["default_effort"].clone();
                let efforts = known["supported_efforts"].clone();
                models.push(model(id, label, default, efforts, &remote_source));
                remote_added = true;
            }
        }
    }

    // Layer 3: compiled-in bundled catalogue.json.
    let known_source = source(
        "static_fallback",
        "bundled compatibility catalog",
        observed_at,
        "unknown",
    );
    for known in declared["models"].as_array().into_iter().flatten() {
        let id = known["id"].as_str().unwrap_or_default();
        if seen && asked["known_too"] != true {
            break;
        }
        if listed.insert(id.to_string()) {
            let label = known["label"].as_str().unwrap_or_default();
            let default = known["default_effort"].clone();
            let efforts = known["supported_efforts"].clone();
            models.push(model(id, label, default, efforts, &known_source));
        }
    }

    let availability = match (installed, seen) {
        (false, _) => "unavailable",
        (true, true) => "available",
        (true, false) => "unknown",
    };
    let catalogue_source = if primary_seen {
        let kind = asked["source_kind"].as_str().unwrap_or("cli_probe");
        let detail = asked["detail"].as_str().unwrap_or_default();
        source(kind, detail, observed_at, "fresh")
    } else if live_added {
        let (kind, detail) = discovery
            .live_source
            .unwrap_or(("api_probe", "live provider discovery"));
        source(kind, detail, observed_at, "fresh")
    } else if remote_added {
        remote_source
    } else {
        known_source
    };

    let scope = declared["effort_scope"].as_str().unwrap_or("provider");
    let efforts = declared["efforts"]
        .as_array()
        .filter(|efforts| !efforts.is_empty());
    let mut row = Map::new();
    row.insert("id".to_string(), json!(tool));
    row.extend(shown.clone());
    let more = json!({
        "installed": installed,
        "availability": availability,
        "cli_version": version,
        "cli_version_source": version_source,
        "authenticated": null,
        "authentication_source": not_seen("backend_auth status is not joined in P1"),
        "supported_efforts": efforts.filter(|_| scope != "model"),
        "supported_efforts_scope": (scope == "provider_flag").then_some("provider_flag"),
        "model_effort_compatibility": (scope == "provider_flag").then_some("unknown"),
        "models": models,
        "source": catalogue_source,
    });
    if let Value::Object(more) = more {
        row.extend(more);
    }
    Value::Object(row)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const AT: &str = "2027-01-15T08:00:00Z";

    #[test]
    fn anthropic_api_models_parses_live_ids_display_names_and_efforts() {
        let body = json!({
            "data": [
                {"id": "claude-opus-5-7", "display_name": "Claude Opus 5.7"},
                {"id": "claude-sonnet-5-6", "display_name": "  Claude Sonnet 5.6  "},
                {"id": "claude-sonnet-5-6", "display_name": "Duplicate"},
                {"id": "claude-fable-5-3", "display_name": ""},
                {"id": "not-a-claude-model", "display_name": "Ignored"},
                {"id": "", "display_name": "Empty"},
            ]
        })
        .to_string();
        let efforts = declared("claude")["efforts"].clone();
        let models = anthropic_api_models(&body, &efforts, AT);
        assert_eq!(models.len(), 3);
        assert_eq!(models[0]["id"], "claude-opus-5-7");
        assert_eq!(models[0]["label"], "Claude Opus 5.7");
        assert_eq!(
            models[0]["supported_efforts"],
            json!(["low", "medium", "high", "xhigh", "max"])
        );
        assert_eq!(models[0]["source"]["kind"], "api_probe");
        assert_eq!(models[0]["source"]["detail"], "anthropic /v1/models");
        assert_eq!(models[1]["label"], "Claude Sonnet 5.6");
        assert_eq!(models[2]["id"], "claude-fable-5-3");
        assert_eq!(models[2]["label"], "claude-fable-5-3");
    }

    #[test]
    fn agy_acp_models_reads_available_models_and_falls_back_to_config_options() {
        let with_available = json!({
            "sessionId": "s-1",
            "models": {
                "availableModels": [
                    {"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
                    {"modelId": "gemini-helium-high", "name": "Gemini Helium (High)"},
                    {"modelId": "gemini-helium-high", "name": "Dup"},
                ]
            }
        });
        let parsed = agy_acp_models(&with_available, AT);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["id"], "gemini-4-neon-high");
        assert_eq!(parsed[1]["id"], "gemini-helium-high");
        assert_eq!(parsed[1]["label"], "Gemini Helium (High)");
        assert_eq!(parsed[1]["source"]["kind"], "cli_probe");
        assert_eq!(parsed[1]["source"]["detail"], "agy acp availableModels");

        let config_only = json!({
            "sessionId": "s-2",
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "options": [
                        {"value": "gemini-5-nova", "name": "Gemini 5 Nova"}
                    ]
                }
            ]
        });
        let fallback = agy_acp_models(&config_only, AT);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0]["id"], "gemini-5-nova");
        assert_eq!(fallback[0]["label"], "Gemini 5 Nova");
    }

    #[test]
    fn validate_remote_catalogue_rejects_malformed_and_accepts_valid() {
        assert!(validate_remote_catalogue("").is_none());
        assert!(validate_remote_catalogue("[]").is_none());
        assert!(validate_remote_catalogue(r#"{"claude": {}}"#).is_none());
        assert!(
            validate_remote_catalogue(
                r#"{"claude": {"shown": {}, "models": [{"id": ""}]}, "codex": {"shown": {}, "models": []}}"#
            )
            .is_none()
        );
        let valid = json!({
            "claude": {"shown": {"label": "Claude"}, "models": [{"id": "claude-opus-5-8", "label": "Claude Opus 5.8"}]},
            "codex": {"shown": {"label": "Codex"}, "models": [{"id": "gpt-6.4-astra", "label": "GPT-6.4 Astra"}]},
        })
        .to_string();
        assert!(validate_remote_catalogue(&valid).is_some());
    }

    #[test]
    fn layering_prioritizes_live_over_remote_over_static_fallback() {
        let remote = validate_remote_catalogue(
            &json!({
                "claude": {
                    "shown": {"label": "Claude"},
                    "models": [
                        {"id": "claude-opus-5-7", "label": "Remote Opus 5.7", "default_effort": null, "supported_efforts": ["low", "high"]},
                        {"id": "claude-sonnet-5-6", "label": "Remote Sonnet 5.6", "default_effort": null, "supported_efforts": ["low", "high"]}
                    ]
                },
                "codex": {"shown": {"label": "Codex"}, "models": []}
            })
            .to_string(),
        )
        .unwrap();
        let efforts = declared("claude")["efforts"].clone();
        let live = anthropic_api_models(
            &json!({"data": [{"id": "claude-opus-5-7", "display_name": "Live Opus 5.7"}]})
                .to_string(),
            &efforts,
            AT,
        );
        let found = Found {
            program: Some("/synthetic/bin/claude"),
            version: None,
            models: None,
        };
        let row = row_with_discovery(
            "claude",
            &found,
            &Discovery {
                live_models: &live,
                live_source: Some(("api_probe", "anthropic /v1/models")),
                remote_catalogue: Some(&remote),
                remote_freshness: "fresh",
            },
            AT,
        );
        assert_eq!(row["availability"], "available");
        assert_eq!(row["source"]["kind"], "api_probe");
        let models = row["models"].as_array().unwrap();
        let find = |id: &str| models.iter().find(|m| m["id"] == id).unwrap();
        // Live wins over remote for claude-opus-5-7.
        assert_eq!(find("claude-opus-5-7")["label"], "Live Opus 5.7");
        assert_eq!(find("claude-opus-5-7")["source"]["kind"], "api_probe");
        // Remote fills claude-sonnet-5-6 before static fallback.
        assert_eq!(find("claude-sonnet-5-6")["label"], "Remote Sonnet 5.6");
        assert_eq!(
            find("claude-sonnet-5-6")["source"]["kind"],
            "remote_catalogue"
        );
        // Bundled catalogue still fills remaining static entries.
        assert_eq!(find("claude-opus-5-6")["source"]["kind"], "static_fallback");
    }

    #[test]
    fn remote_catalogue_serves_agy_acp_when_live_probe_is_empty() {
        let remote = validate_remote_catalogue(
            &json!({
                "claude": {"shown": {"label": "Claude"}, "models": []},
                "codex": {"shown": {"label": "Codex"}, "models": []},
                "agy": {
                    "shown": {"label": "Antigravity"},
                    "models": [
                        {"id": "gemini-5-remote-high", "label": "Gemini 5 Remote (High)", "default_effort": null, "supported_efforts": null}
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();
        let found = Found {
            program: Some("/synthetic/bin/agy"),
            version: None,
            models: None,
        };
        let row = row_with_discovery(
            "agy-acp",
            &found,
            &Discovery {
                live_models: &[],
                live_source: None,
                remote_catalogue: Some(&remote),
                remote_freshness: "fresh",
            },
            AT,
        );
        assert_eq!(row["source"]["kind"], "remote_catalogue");
        assert_eq!(row["models"][0]["id"], "gemini-5-remote-high");
        assert_eq!(row["models"][0]["source"]["kind"], "remote_catalogue");
    }
}
