//! Model output cannot invent an option, rewrite a transcript or approve a card.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use clarp_kernel::artifacts::decisions::Decision;
use clarp_kernel::artifacts::voice_match::proposal;
use serde_json::{Value, json};

fn request(shape: &Value) -> Decision {
    let mut fields = json!({
        "decision_id": "decision-voice",
        "question": "Which one?",
        "context": "",
        "status": "pending",
        "resolved_choice": "",
        "resolved_by": "",
        "revision": 1,
        "allow_custom_text": true,
        "blocks_progress": false,
        "priority_reason": "",
        "urgency": "normal",
        "response_effort": "quick",
    });
    for (key, value) in shape.as_object().unwrap() {
        fields[key] = value.clone();
    }
    serde_json::from_value(fields).unwrap()
}

#[test]
fn proposals_are_scoped_to_the_card() {
    let mut d = request(
        &json!({"response_type":"single_choice","options":[{"id":"s","label":"Small"}],"yes_label":"Yes","no_label":"No"}),
    );
    let reply = |action: &str, id: Value| json!({"action":action,"option_id":id}).to_string();
    let words = "  Go with the cheaper one. ";
    assert_eq!(
        proposal(&d, words, &reply("option", json!("s"))).unwrap()["label"],
        "Small"
    );
    assert!(proposal(&d, words, &reply("option", json!("other"))).is_none());
    assert!(proposal(&d, words, &reply("accepted", Value::Null)).is_none());
    assert!(proposal(&d, words, &reply("custom", json!("s"))).is_none());
    assert_eq!(
        proposal(&d, words, &reply("custom", Value::Null)).unwrap()["text"],
        words
    );
    d.response_type = "approval".into();
    assert_eq!(
        proposal(&d, words, &reply("accepted", Value::Null)).unwrap()["kind"],
        "confirmation_required"
    );
}
