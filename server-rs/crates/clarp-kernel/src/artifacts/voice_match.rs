//! Interpretations are proposals only. Only a separate explicit answer resolves a card.
use super::decisions::Decision;
use serde_json::{Value, json};

pub const INSTRUCTIONS: &str = include_str!("voice-match.txt");
pub const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["action","option_id"],"properties":{"action":{"type":"string","enum":["next","undo","cancel","custom","accepted","rejected","option"]},"option_id":{"type":["string","null"]}}}"#;

pub fn input(decision: &Decision, transcript: &str, commands: Option<&Value>) -> Value {
    json!({"question":decision.question,"context":decision.context,"type":decision.response_type,
        "yes_label":decision.yes_label,"no_label":decision.no_label,"options":decision.options,
        "commands":commands,"transcript":transcript})
}

/// Accept only references into this exact card. Text and labels always come from the input.
pub fn proposal(decision: &Decision, transcript: &str, answer: &str) -> Option<Value> {
    let result: Value = serde_json::from_str(answer).ok()?;
    if result.as_object()?.len() != 2 {
        return None;
    }
    let action = result.get("action")?.as_str()?;
    let id = result.get("option_id")?;
    if action != "option" && !id.is_null() {
        return None;
    }
    match action {
        "custom" => Some(json!({"kind":"custom","text":transcript})),
        "next" | "undo" | "cancel" => Some(json!({"kind":"command","command":action})),
        "accepted" | "rejected" if decision.response_type == "approval" => Some(
            json!({"kind":"confirmation_required","choice":action,"revision":decision.revision}),
        ),
        "option" if decision.response_type == "single_choice" => {
            let id = id.as_str()?;
            let option = decision.options.iter().find(|o| o["id"] == id)?;
            Some(json!({"kind":"option","option_id":id,"label":option["label"]}))
        }
        _ => None,
    }
}
