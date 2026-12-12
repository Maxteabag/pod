//! Validate an operator reply before the routing machine sees any actions.
//! A usable prefix of a failed plan cannot authorize a stop, a handoff,
//! or a local result read that advances a durable cursor.

use std::collections::{BTreeSet, VecDeque};

use super::{Map, Value, python, voice};

#[derive(Clone, Copy)]
pub(in crate::oracle) enum Refusal {
    /// The ordinary failure path for a missing or unreadable legacy reply.
    Unreadable,
    /// A failed or partial plan must not be retried by a queued function.
    RejectedPlan,
}

fn complete(value: &Value) -> bool {
    value
        .get("status")
        .is_none_or(|status| status == "completed")
        && value["error"].is_null()
        && value["incomplete_details"].is_null()
}

/// The router's required arguments are names and request text. Preflight
/// the whole batch against the same declarations that were sent to it.
/// Resolving the target and verifying ownership still belong to the Host.
fn check_call(name: &str, args: &Value, item: &Value) -> Option<()> {
    let params = args.as_object()?;
    let tool = voice::router()["tools"]
        .as_array()?
        .iter()
        .find(|t| t["name"] == name)?;
    for key in tool["parameters"]["required"].as_array()? {
        if python::strip(params.get(key.as_str()?)?.as_str()?).is_empty() {
            return None;
        }
    }
    if matches!(
        name,
        "delegate_to_agent" | "investigate_with_oracle" | "cancel_agent"
    ) && let Some(request) = params.get("request")
    {
        // A stop alone needs no file. For a replacement, the file must
        // identify the exact function that proposed the new request.
        let text = request.as_str()?;
        if !text.is_empty()
            && (python::strip(text).is_empty()
                || python::strip(item["call_id"].as_str()?).is_empty())
        {
            return None;
        }
    }
    Some(())
}

/// Older replies can omit status. Any explicit failure invalidates the
/// whole plan, including a failure on a reasoning item after a function.
pub(in crate::oracle) fn items(answer: &Value) -> Result<VecDeque<Value>, Refusal> {
    use Refusal::{RejectedPlan, Unreadable};
    let fields = answer.as_object().ok_or(Unreadable)?;
    if !fields.contains_key("output") && !fields.contains_key("status") {
        return Ok(VecDeque::new());
    }
    if !complete(answer) {
        return Err(RejectedPlan);
    }
    let output = match fields.get("output") {
        None => &[][..],
        Some(output) => output.as_array().ok_or(Unreadable)?.as_slice(),
    };
    let mut items = VecDeque::with_capacity(output.len());
    let mut ids = BTreeSet::new();
    let calls = output
        .iter()
        .filter(|i| i["type"] == "function_call")
        .count();
    for raw in output {
        if !complete(raw) || (calls > 0 && !raw.is_object()) {
            return Err(RejectedPlan);
        }
        let mut item = raw.clone();
        match raw["type"].as_str() {
            Some("function_call") => {
                // The Host numbers actions by position. Two positions must
                // never claim the same router identity, even across tools.
                if let Some(id) = raw.get("call_id") {
                    let id = python::strip(id.as_str().ok_or(RejectedPlan)?);
                    if id.is_empty() || !ids.insert(id) {
                        return Err(RejectedPlan);
                    }
                }
                // Older, statusless single requests use the original tool
                // refusal path. Always validate stops before dispatch.
                let check = calls > 1
                    || raw["name"] == "cancel_agent"
                    || fields.contains_key("status")
                    || raw.get("status").is_some();
                let invalid = if check { RejectedPlan } else { Unreadable };
                let name = raw["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(invalid)?;
                let text = raw["arguments"].as_str().ok_or(invalid)?;
                let mut args: Value = serde_json::from_str(text).map_err(|_| invalid)?;
                if check {
                    check_call(name, &args, raw).ok_or(RejectedPlan)?;
                }
                // This tool always uses the call's contact. An ignored
                // agent must not make two identical handoffs look distinct.
                if name == "investigate_with_oracle"
                    && let Some(params) = args.as_object_mut()
                {
                    params.shift_remove("agent");
                }
                item["arguments"] = args;
            }
            Some("message") if calls > 0 => {
                raw.as_object().and_then(message).ok_or(RejectedPlan)?;
            }
            Some("error") => return Err(RejectedPlan),
            _ if raw.get("arguments").is_some() => return Err(RejectedPlan),
            _ => {}
        }
        items.push_back(item);
    }
    Ok(items)
}

pub(in crate::oracle) fn message(item: &Map<String, Value>) -> Option<String> {
    let mut text = String::new();
    if let Some(content) = item.get("content") {
        for part in content.as_array()? {
            let part = part.as_object()?;
            if part.get("type").is_some_and(|kind| kind == "output_text") {
                text += part.get("text").map_or(Some(""), Value::as_str)?;
            }
        }
    }
    Some(text)
}
