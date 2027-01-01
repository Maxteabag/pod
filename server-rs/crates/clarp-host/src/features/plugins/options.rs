//! The same ordered option descriptions that the janitor catalogue uses.
use super::*;
use clarp_kernel::janitors::valid_option;
use std::collections::BTreeSet;
pub(super) fn validate(options: &[Value]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for o in options {
        let key = o["key"].as_str().ok_or_else(|| bad("option_key"))?;
        if !seen.insert(key)
            || key.is_empty()
            || matches!(
                key,
                "enabled"
                    | "prompt"
                    | "instructions"
                    | "interval_seconds"
                    | "model"
                    | "backend"
                    | "effort"
            )
            || !o["label"].is_string()
            || !o["description"].is_string()
            || !valid_option(o, &o["default"])
            || o.as_object().is_none_or(|m| {
                m.keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "key"
                            | "label"
                            | "description"
                            | "type"
                            | "default"
                            | "choices"
                            | "min"
                            | "max"
                            | "step"
                            | "max_length"
                    )
                })
            })
            || (o["type"] == "chat_exclusions"
                && (key != "excluded_chats" || o["default"] != json!([])))
            || (key == "excluded_chats" && o["type"] != "chat_exclusions")
        {
            return Err(bad("invalid_option"));
        }
        if o["type"] == "choice" {
            let mut values = BTreeSet::new();
            for c in o["choices"].as_array().ok_or_else(|| bad("choice"))? {
                if !c["label"].is_string()
                    || !c["value"].is_string()
                    || !values.insert(c["value"].as_str())
                {
                    return Err(bad("invalid_choice"));
                }
            }
        }
    }
    Ok(())
}
pub(super) fn check(options: &[Value], values: &BTreeMap<String, Value>) -> Result<()> {
    for (k, v) in values {
        if !options
            .iter()
            .any(|o| o["key"] == k.as_str() && valid_option(o, v))
        {
            return Err(bad("invalid_option_value"));
        }
    }
    Ok(())
}
pub(in crate::features) fn present(options: &[Value], values: &Value) -> Vec<Value> {
    options
        .iter()
        .map(|option| {
            let mut o = option.clone();
            let key = o["key"].as_str().unwrap_or_default();
            let value = values.get(key).unwrap_or(&option["default"]);
            let text = if let Some(choice) = o["choices"]
                .as_array()
                .and_then(|all| all.iter().find(|c| c["value"] == *value))
            {
                choice["label"].clone()
            } else if let Some(list) = value.as_array() {
                json!(if list.is_empty() {
                    "None".to_owned()
                } else {
                    format!("{} chats excluded", list.len())
                })
            } else if value.is_string() {
                value.clone()
            } else {
                json!(value.to_string())
            };
            o["display_value"] = text;
            o["value"] = value.clone();
            o
        })
        .collect()
}

pub(super) fn patch(state: &mut Installed, b: &Bundle, body: &Value) -> Result<()> {
    let job = &b.package.janitors[0];
    let map = body.as_object().ok_or_else(|| bad("invalid_patch"))?;
    for (key, value) in map {
        match key.as_str() {
            "revision" => {}
            "options" => {
                for (k, v) in value.as_object().ok_or_else(|| bad("options"))? {
                    if v.is_null() {
                        state.options.remove(k);
                    } else {
                        state.options.insert(k.clone(), v.clone());
                    }
                }
                check(&job.options, &state.options)?;
            }
            "prompt" => {
                let text = super::super::package_control::prompt_override(value, &b.prompt)?;
                if text != state.prompt {
                    state.prompt_base = text.as_ref().map(|_| review::model::revision(&b.prompt));
                    state.prompt = text;
                }
            }
            "model" | "effort" | "backend" => {
                let text = value
                    .as_str()
                    .ok_or_else(|| bad("invalid_model"))?
                    .to_owned();
                match key.as_str() {
                    "model" => state.model = text,
                    "effort" => state.effort = text,
                    _ if text.is_empty()
                        || crate::proactive::PROVIDERS.contains(&text.as_str()) =>
                    {
                        state.backend = text
                    }
                    _ => return Err(bad("unknown_backend")),
                }
            }
            "interval_seconds" => {
                state.interval = Some(
                    value
                        .as_u64()
                        .filter(|n| (60..=86400).contains(n))
                        .ok_or_else(|| bad("interval_seconds"))?,
                )
            }
            _ => return Err(bad("unknown_setting")),
        }
    }
    Ok(())
}
