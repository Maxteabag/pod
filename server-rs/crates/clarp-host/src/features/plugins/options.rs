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
                let text = if value.is_null() {
                    b.prompt.as_str()
                } else {
                    value
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| bad("invalid_instructions"))?
                };
                state.prompt = clarp_kernel::janitors::book::set_instructions(
                    &mut state.prompt_base,
                    &b.prompt,
                    text,
                );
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
                        if state.backend != text && !b.package.dashboards.is_empty() {
                            if !map.contains_key("model") {
                                state.model.clear();
                            }
                            if !map.contains_key("effort") {
                                state.effort.clear();
                            }
                        }
                        state.backend = text
                    }
                    _ => return Err(bad("unknown_backend")),
                }
            }
            "interval_seconds" => {
                state.interval = Some(
                    value
                        .as_u64()
                        .filter(|n| *n > 0 && *n <= (i64::MAX / 1000) as u64)
                        .ok_or_else(|| bad("interval_seconds"))?,
                )
            }
            _ => return Err(bad("unknown_setting")),
        }
    }
    Ok(())
}

/// Match by declared parent function. The client never needs to know a template
/// name. Current settings come from the existing janitor book.
pub(super) fn builtins(app: &App, parent: &Value, rows: &mut Vec<Value>) -> Result<()> {
    use clarp_kernel::janitors::{self, book::instruction_version};
    for template in janitors::templates()
        .iter()
        .filter(|t| t.get("function_id") == Some(parent))
    {
        let id = template["id"]
            .as_str()
            .ok_or_else(|| bad("invalid_template_id"))?;
        let Some(config) = app.janitors.builtin_config(id) else {
            continue;
        };
        let Some(agent) = janitors::own_id(id).and_then(|key| app.anyone(key)) else {
            continue;
        };
        let values = Value::Object(
            janitors::option_values(id, Some(&Value::Object(config.options)))
                .map_err(store::disk)?,
        );
        let fields = template["options"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let custom = present(fields, &values)
            .into_iter()
            .filter(|o| o["key"] != "instructions" && o["key"] != "interval_seconds")
            .collect::<Vec<_>>();
        let (default, revision) = instruction_version(template).unwrap_or_default();
        let session = &agent.record.session;
        rows.push(json!({
     "id":id, "name":template["name"], "description":template["description"],
     "contact_session":session, "revision":config.revision,
     "hook":{"kind":template["default_trigger_id"]}, "options":custom,
     "settings_route":format!("/janitors/{session}/configure"),
     "enabled_route":format!("/janitors/{session}/enabled"),
     "default_config":{"prompt":default}, "default_revision":revision,
     "current_config":{"enabled":config.enabled,"prompt":values["instructions"],
         "model":agent.record.model,"backend":agent.record.backend,"effort":agent.record.effort},
     "instructions_customized":config.instructions_base.is_some(),
     "prompt_customized":config.instructions_base.is_some(),
     "new_default_available":config.instructions_base.is_some_and(|base|base!=revision)
 }));
    }
    Ok(())
}

pub(super) fn check_runtime(app: &App, s: &Installed, b: &Bundle) -> Result<()> {
    use crate::features::janitor_defaults::{Tier, resolve};
    let r = resolve(app, Tier::Deep, &s.backend, &s.model, &s.effort);
    let compatible = clarp_backend::by_id(&r.backend).is_some_and(|tool| {
        let reading = clarp_backend::Reading::default();
        (tool.reads_bare() || (!b.package.dashboards.is_empty() && r.backend == "agy-acp"))
            && if b.package.access.web {
                tool.reads_web(&reading).is_some()
            } else {
                tool.reads(&reading).is_some()
            }
    });
    if !compatible {
        if !b.package.dashboards.is_empty() {
            return Err(bad(
                "Select a dashboard subscription reader. The current selection cannot be used.",
            ));
        }
        return Err(bad(
            "Choose a Deep model that supports this access. Claude and Codex currently do.",
        ));
    }
    Ok(())
}
pub(super) fn supports(id: &str, web: bool) -> bool {
    clarp_backend::by_id(id).is_some_and(|tool| {
        let reading = clarp_backend::Reading::default();
        tool.reads_bare()
            && if web {
                tool.reads_web(&reading).is_some()
            } else {
                tool.reads(&reading).is_some()
            }
    })
}
