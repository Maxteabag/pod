#![allow(clippy::unwrap_used)]

use clarp_kernel::chat_view::{View, prompt_with_reminder, strip_prompt_context};
use clarp_kernel::hidden_coordination::{self as rules, Mode, Visibility};
use serde_json::{Value, json};

#[test]
fn coordination_choices_and_policy_follow_the_reference() {
    let vectors: Value =
        serde_json::from_str(include_str!("fixtures/hidden-coordination-vectors.json")).unwrap();
    let choices = vectors["choices"].as_array().unwrap();
    for case in choices {
        let text = |field: &str| case[field].as_str().unwrap();
        let global = case["global_choice"]
            .as_str()
            .and_then(Visibility::read)
            .unwrap_or_default();
        let chat = rules::chat_choice(text("own")).unwrap();
        let mode = Mode::parse(text("mode")).unwrap().unwrap();
        assert_eq!(json!(mode.policy(global, chat)), case["policy"]);
        assert_eq!(
            json!({"coordination_visibility": chat.unwrap_or(global), "coordination_override": chat}),
            case["snapshot"]
        );
    }
    let inputs = vectors["inputs"].as_array().unwrap();
    for input in inputs {
        let raw = input["raw"].as_str().unwrap_or("");
        let normalized = Visibility::read(raw).map_or("", Visibility::word);
        assert_eq!(normalized, input["normalized"]);
        let global = if normalized.is_empty() {
            json!({"error":rules::GLOBAL_ERROR})
        } else {
            json!(normalized)
        };
        assert_eq!(global, input["global"]);
        let chat = rules::chat_choice(raw)
            .map(|choice| json!(choice.map_or("", Visibility::word)))
            .unwrap_or_else(|error| json!({"error":error}));
        assert_eq!(chat, input["chat"]);
    }
    assert_eq!(choices.len(), 27);
    assert_eq!(inputs.len(), 6);
    assert_eq!(rules::reminder("ivy", &["Boss"]), vectors["reminder"]);
}

#[test]
fn coordination_and_conversation_reminders_keep_the_reference_envelope() {
    let coordination = rules::reminder("ivy", &["Boss"]);
    let conversation = View::Conversation.reminder("ivy");
    let again = rules::reminder_again(&["Boss"]);
    let view_again = View::Conversation.reminder_after(Some(View::Conversation), "ivy");
    let view_left = View::Session.reminder_after(Some(View::Casual), "ivy");
    assert_eq!(
        View::Conversation.reminder_after(Some(View::Session), "ivy"),
        conversation
    );
    for reminder in [coordination, conversation, again, view_again, view_left] {
        let prompt = prompt_with_reminder("hello", &reminder);
        assert_eq!(
            prompt,
            format!(
                "--- Clarp team context ---\n{reminder}\n--- End Clarp team context ---\n\nhello"
            )
        );
        assert_eq!(strip_prompt_context(&prompt).as_deref(), Some("hello"));
    }
    assert_eq!(prompt_with_reminder("hello", ""), "hello");
}

#[test]
fn a_turn_that_answers_several_agents_is_told_of_each_once() {
    let one = rules::reminder("ivy", &["Boss"]);
    let two = rules::reminder("ivy", &["Boss", "Oak", "Boss"]);
    assert_eq!(
        two,
        one.replace(
            "a message from another agent (Boss)",
            "messages from other agents (Boss, Oak)"
        )
    );
    assert!(rules::reminder("ivy", &[""]).contains("a message from another agent. The user"));
}
