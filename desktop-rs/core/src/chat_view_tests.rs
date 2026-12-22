use std::collections::HashSet;

use serde_json::json;

use super::*;
use crate::i18n;
use crate::json::Object;
use crate::protocol::{Agent, Message};
use crate::settings::Settings;

fn obj(value: serde_json::Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn chat_view_enum_parses_casual_and_maps_wire_values() {
    assert_eq!(ChatView::parse("casual"), Some(ChatView::Casual));
    assert_eq!(ChatView::parse(" Casual "), Some(ChatView::Casual));
    assert_eq!(ChatView::parse("conversation"), Some(ChatView::Conversation));
    assert_eq!(ChatView::parse("session"), Some(ChatView::Session));
    assert_eq!(ChatView::parse("unknown"), None);
    assert_eq!(decoded("casual"), Some(CASUAL));
    assert!(ChatView::Casual.is_clean_chat());
    assert!(ChatView::Conversation.is_clean_chat());
    assert!(!ChatView::Session.is_clean_chat());
    assert!(is_clean_chat("casual"));
    assert!(is_clean_chat("conversation"));
    assert!(!is_clean_chat("session"));
    assert_eq!(ChatView::Casual.wire_for_host(true), CASUAL);
    assert_eq!(ChatView::Casual.wire_for_host(false), CONVERSATION);
    assert_eq!(ChatView::Conversation.wire_for_host(false), CONVERSATION);
    assert_eq!(ChatView::Session.wire_for_host(true), SESSION);
}

#[test]
fn default_view_persists_casual_and_migrates_legacy_clean_chat() {
    let mut settings = Settings::in_memory();
    assert_eq!(default_view(&settings), ChatView::Session);

    // Legacy boolean setting without DEFAULT_KEY reads as Conversation.
    settings.set(CLEAN_KEY, true);
    assert_eq!(default_view(&settings), ChatView::Conversation);

    set_default_view(&mut settings, ChatView::Casual);
    assert_eq!(default_view(&settings), ChatView::Casual);
    assert_eq!(settings.get(DEFAULT_KEY).and_then(Value::as_str), Some(CASUAL));

    set_default_view(&mut settings, ChatView::Conversation);
    assert_eq!(default_view(&settings), ChatView::Conversation);
    assert!(settings.boolean(CLEAN_KEY, false));

    set_default_view(&mut settings, ChatView::Session);
    assert_eq!(default_view(&settings), ChatView::Session);
    assert!(settings.get(DEFAULT_KEY).is_none());
    assert!(!settings.boolean(CLEAN_KEY, false));
}

#[test]
fn effective_with_default_honors_own_settings_host_and_session_precedence() {
    assert_eq!(effective_with_default(Some("casual"), ChatView::Session, "session"), ChatView::Casual);
    assert_eq!(effective_with_default(Some("session"), ChatView::Casual, "casual"), ChatView::Session);
    assert_eq!(effective_with_default(None, ChatView::Casual, "session"), ChatView::Casual);
    assert_eq!(effective_with_default(None, ChatView::Conversation, "casual"), ChatView::Conversation);
    assert_eq!(effective_with_default(None, ChatView::Session, "casual"), ChatView::Casual);
    assert_eq!(effective_with_default(None, ChatView::Session, ""), ChatView::Session);
}

#[test]
fn casual_rows_and_agent_snapshot_decode_and_project_as_clean_chat() {
    let mut agent = Agent::from_json(&obj(json!({"session": "rachel", "chat_view": "casual"})));
    assert_eq!(agent.chat_view, "casual");
    agent.patch(&obj(json!({"chat_view": "Casual"})));
    assert_eq!(agent.chat_view, "casual");

    let rows = vec![
        Message::from_json(&obj(json!({"id": "u-1", "role": "user", "text": "Status?", "trace_id": "t-1", "view": "casual"}))),
        Message::from_json(&obj(json!({"id": "w-1", "role": "assistant", "text": "", "trace_id": "t-1", "view": "session"}))),
        Message::from_json(&obj(json!({"id": "f-1", "role": "assistant", "text": "All green.", "trace_id": "t-1", "view": "casual", "session_rows": 1}))),
    ];
    assert!(tagged(&rows));
    assert!(in_conversation(&rows[0]));
    assert!(!in_conversation(&rows[1]));
    assert!(in_conversation(&rows[2]));

    let projected = project(&rows, &HashSet::new());
    let hidden: HashSet<&str> = projected.hidden_rows.iter().map(String::as_str).collect();
    assert_eq!(hidden, HashSet::from(["w-1"]));
    assert!(projected.anchors.contains_key("f-1"));
}

#[test]
fn menu_options_and_casual_translations_exist_in_all_shipped_locales() {
    assert_eq!(menu_options(false).len(), 3);
    assert_eq!(menu_options(true).len(), 4);
    assert_eq!(menu_options(true)[3].0, CASUAL);

    for lang in i18n::LANGUAGES {
        let label = i18n::translate_in(lang.tag, "chat view", "Casual", "", None, &[]);
        let detail = i18n::translate_in(lang.tag, "", CASUAL_DETAIL, "", None, &[]);
        assert!(!label.is_empty(), "{}: empty Casual label", lang.tag);
        assert!(!detail.is_empty(), "{}: empty Casual detail", lang.tag);
        if lang.tag != "en" {
            assert_ne!(label, "Casual", "{}: Casual label missing translation", lang.tag);
            assert_ne!(detail, CASUAL_DETAIL, "{}: Casual detail missing translation", lang.tag);
        }
    }
}
