use super::behind::Behind;
use super::{account, credentials, uuid_of};
use serde_json::json;

#[test]
fn the_uuid_of_a_user_line_is_read() {
    let line = json!({"type": "user", "uuid": "u-1", "message": {"role": "user"}}).to_string();
    assert_eq!(uuid_of(&line).as_deref(), Some("u-1"));
    assert_eq!(uuid_of(r#"{"type":"user"}"#), None);
    assert_eq!(uuid_of(r#"{"uuid": ""}"#), None);
}

#[test]
fn a_claude_login_is_its_account_its_key_or_its_refresh_token() {
    let said = json!({"oauthAccount": {"accountUuid": "a"}, "numStartups": 4});
    assert_eq!(account(&said), Some("a"));
    assert_eq!(account(&json!({"numStartups": 5})), Some(""));
    // A key login is told by its key.
    assert_eq!(account(&json!({"primaryApiKey": "k1"})), Some("k1"));
    let said = json!({"claudeAiOauth": {"refreshToken": "r1", "accessToken": "a1"}});
    assert_eq!(credentials(&said), Some("r1"));
    assert_eq!(credentials(&json!({})), Some(""));
}

#[test]
fn a_request_between_turns_is_told_once_with_what_set_it_off() {
    let list = |tasks: &[&str]| {
        let tasks: Vec<_> = tasks.iter().map(|task| json!({"task_id": task})).collect();
        json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks})
    };
    let answer = |id: &str| {
        let usage = json!({"input_tokens": 2, "cache_read_input_tokens": 40, "output_tokens": 1});
        json!({"type": "assistant", "message": {"id": id, "content": [], "usage": usage}})
    };
    let mut behind = Behind::default();
    let call = json!({"type": "tool_use", "name": "Monitor", "id": "call"});
    behind.line(&json!({"type": "assistant", "message": {"content": [call]}}));
    behind.line(&list(&["build", "log"]));
    behind.line(
        &json!({"type": "system", "subtype": "task_started", "task_id": "log", "tool_use_id": "call"}),
    );
    let told = behind.request(&answer("a")).unwrap();
    assert!(told.contains("no task ended, watched by log"), "{told}");
    assert!(told.ends_with("tokens read: 42"), "{told}");
    // One answer is told line by line.
    assert_eq!(behind.request(&answer("a")), None);

    behind.line(&json!({"type": "system", "subtype": "task_notification", "task_id": "build"}));
    behind.line(&list(&["log"]));
    assert!(!behind.commands());
    let told = behind.request(&answer("b")).unwrap();
    assert!(told.contains("task build ended"), "{told}");
}
