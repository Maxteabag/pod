//! What the janitor answered, as the request a card is made of.

use clarp_speech::markup::clean_for_display;
use serde_json::{Map, Value, json};

use super::super::janitor::clip;
use super::{Check, Failure};

/// The form the user is asked to fill in, where the answer asks for one.
pub(super) fn form(answer: &Value) -> Option<&str> {
    (answer["response_type"] == "form").then(|| answer["form_id"].as_str().unwrap_or_default())
}

/// An open card the user is no longer to be asked, and why.
#[derive(Debug, PartialEq)]
pub(super) struct Withdrawal {
    pub(super) decision_id: String,
    pub(super) reason: String,
}

/// The open cards the answer takes back. To keep one or take it back is all it can say: an
/// answer to a card is the user's alone.
pub(super) fn withdrawals(answer: &Value, open: &[String]) -> Check<Vec<Withdrawal>> {
    let mut found = Vec::new();
    for card in answer["open_cards"].as_array().into_iter().flatten() {
        let decision_id = card["decision_id"].as_str().unwrap_or_default().to_owned();
        match card["verdict"].as_str() {
            Some("keep") => {}
            Some("withdraw") if open.contains(&decision_id) => found.push(Withdrawal {
                reason: field(card, "reason", 300),
                decision_id,
            }),
            _ => return Err(Failure::Error("invalid_card_verdict")),
        }
    }
    Ok(found)
}

fn field(value: &Value, key: &str, max: usize) -> String {
    let raw = value[key].as_str().unwrap_or_default();
    clip(&clean_for_display(raw, true), max).trim().to_owned()
}

/// The request a verdict describes, in the shape and the lengths a card takes.
pub(super) fn card(answer: &Value) -> Check<Map<String, Value>> {
    let invalid = || Failure::Error("invalid_decision");
    let title = field(answer, "title", 120);
    let question = field(answer, "question", 600);
    let mut context = field(answer, "context", 1200);
    if answer["action"] != "create_decision" || title.is_empty() || question.is_empty() {
        return Err(invalid());
    }
    let mut fields = Map::new();
    let mut response_type = answer["response_type"].clone();
    let mut effort = "quick";
    match answer["response_type"].as_str() {
        Some("approval") => {
            for key in ["yes_label", "no_label"] {
                let label = field(answer, key, 60);
                if !label.is_empty() {
                    fields.insert(key.into(), json!(label));
                }
            }
        }
        Some("single_choice") => {
            let mut options = options(answer).ok_or_else(invalid)?;
            // A card has room for three; the free answer takes any of the others.
            for more in options.split_off(options.len().min(3)) {
                context.push_str(&format!("\n+ {}", field(&more, "label", 160)));
            }
            let recommended = &answer["recommended_option_id"];
            if options.iter().any(|o| o["id"] == *recommended) {
                fields.insert("recommended_option_id".into(), recommended.clone());
            }
            fields.insert("options".into(), json!(options));
            fields.insert("allow_custom_text".into(), json!(true));
        }
        // Every app can open the chat with the form from a card that takes the user's own
        // words, and such a card offers no button that would answer in place of the form.
        Some("form") => {
            response_type = json!("text_input");
            effort = "review";
        }
        _ => return Err(invalid()),
    }
    let blocking = answer["blocks_progress"].as_bool().unwrap_or(false);
    let urgent = answer["urgency"] == "high";
    if blocking || urgent {
        let reason = if context.is_empty() {
            &question
        } else {
            &context
        };
        fields.insert("priority_reason".into(), json!(reason));
    }
    fields.insert("title".into(), json!(title));
    fields.insert("question".into(), json!(question));
    fields.insert("context".into(), json!(context));
    fields.insert("response_type".into(), response_type);
    fields.insert("response_effort".into(), json!(effort));
    fields.insert("blocks_progress".into(), json!(blocking));
    fields.insert(
        "urgency".into(),
        json!(if urgent { "time_sensitive" } else { "normal" }),
    );
    Ok(fields)
}

/// The options as they were offered, each with an id a card accepts. `None`: not a choice.
fn options(answer: &Value) -> Option<Vec<Value>> {
    let mut options: Vec<Value> = Vec::new();
    for (at, option) in answer["options"].as_array()?.iter().enumerate() {
        let label = field(option, "label", 160);
        if label.is_empty() {
            return None;
        }
        let mut id = field(option, "id", 81);
        let fits = (1..=80).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'));
        if !fits || options.iter().any(|o| o["id"] == id) {
            id = format!("option_{}", at + 1);
        }
        options.push(
            json!({"id": id, "label": label, "description": field(option, "description", 400)}),
        );
    }
    (options.len() >= 2).then_some(options)
}
