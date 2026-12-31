//! The runtime stays parked: a request is only ever answered by the test.
use clarp_core::chat_key::Session;
use clarp_core::json::Object;
use clarp_core::turn_error::{Action, TurnError};
use serde_json::{Value, json};

use crate::backend_sign_in::SignInState;
use crate::connection::forget_order::idle_engine;
use crate::turn_retry::RetryState;
use crate::{Change, Engine};

const A: &str = "https://a.invalid";
const B: &str = "https://b.invalid";

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

/// Connected to A, with one agent.
fn app() -> Engine {
    let mut app = idle_engine(A);
    app.roster_rows.awaiting_endpoint = false;
    app.connected = true;
    app.roster.apply_snapshot(&object(json!({"agents":[{"session":"rachel","agent_id":"r1"}]})));
    app
}

fn reconnect(app: &mut Engine) {
    app.token = "old".into();
    app.reconnect();
    app.connected = true;
}

fn retry() -> (TurnError, Action) {
    let error = TurnError::from_json(&json!({
        "code": "overloaded", "message_id": "m1", "text": "The provider is busy.",
        "actions": [{"id": "retry", "label": "Try again"}],
    }))
    .unwrap();
    let action = error.actions.first().cloned().expect("a retry");
    (error, action)
}

#[test]
fn an_unanswered_queue_action_does_not_lock_its_message() {
    let mut app = app();
    app.load_turn_queue("rachel");
    app.update_queued_turn("q1", "new words");
    app.send_queued_turn("q2");
    assert!(app.queued_turn_saving("rachel", "q1") && app.turn_queue_acting("rachel"));
    app.changes.clear();
    reconnect(&mut app);
    assert!(!app.queued_turn_saving("rachel", "q1"));
    assert!(!app.turn_queue_acting("rachel"));
    assert!(app.changes.contains(&Change::Queue("rachel".into())));
    // What became of them is read once the Host is known again.
    app.queue_server_info(&Object::new());
    assert!(app.turn_queue_loading());
}

#[test]
fn a_retry_that_never_answered_can_be_pressed_again() {
    let mut app = app();
    let (error, action) = retry();
    app.turn_retry("rachel", &error, &action);
    assert_eq!(app.turn_retry_state("rachel", "m1", &action.id), Some(RetryState::Sending));
    reconnect(&mut app);
    assert!(matches!(app.turn_retry_state("rachel", "m1", &action.id), Some(RetryState::Failed(0, _))));
    app.turn_retry("rachel", &error, &action);
    assert_eq!(app.turn_retry_state("rachel", "m1", &action.id), Some(RetryState::Sending));
}

#[test]
fn stops_tool_details_and_starts_are_free_again_after_a_reconnect() {
    let mut app = app();
    app.stop_session(&Session::new("rachel"));
    app.load_tool_details("rachel", "m1");
    assert!(app.start_anonymous_agent("claude", "", ""));
    assert!(!app.start_anonymous_agent("claude", "", ""), "one start at a time");
    reconnect(&mut app);
    // Another device's Stop is heard again. (Its line may well be empty:
    // the transcript already says that the user stopped the chat.)
    app.changes.clear();
    app.stop_state_event("rachel", &object(json!({"kind":"interrupted","detail":{"source":"user_stop","stop_actor":"user","stop_actor_verified":true}})));
    assert!(app.changes.contains(&Change::Stopped("rachel".into())));
    app.load_tool_details("rachel", "m1");
    assert_eq!(app.tool_detail_requests.len(), 1, "the new connection was asked");
    assert!(app.start_anonymous_agent("claude", "", ""));
}

#[test]
fn an_upload_ends_with_its_connection_and_never_outlives_the_app() {
    let mut app = app();
    let file = std::env::temp_dir().join(format!("clarp-upload-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&file, "notes").unwrap();
    app.attach_file(&Session::new("rachel"), &file);
    assert_eq!(app.attachments(&Session::new("rachel"))[0]["status"], "uploading");
    reconnect(&mut app);
    assert!(!app.uploading());
    assert_eq!(app.attachments(&Session::new("rachel"))[0]["status"], "failed");
    // Saved while it ran, then the app was closed.
    app.attach_file(&Session::new("rachel"), &file);
    app.pending_uploads.clear();
    assert_eq!(app.attachments(&Session::new("rachel"))[1]["status"], "failed");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_running_sign_in_is_read_on_after_a_reconnect() {
    let mut app = app();
    let url = "https://auth.example/device";
    app.start_backend_sign_in("rachel", "codex");
    app.sign_in_json("backend-sign-in:start:codex", &object(json!({"status":"running","verification_url":url,"awaiting_code":true})));
    app.send_backend_sign_in_code("rachel", "codex", "1234");
    assert_eq!(app.backend_sign_in("rachel", "codex"), Some(SignInState::Checking));
    reconnect(&mut app);
    // The computer never got the code: it asks for it again.
    let waiting = object(json!({"tasks":{"codex":{"status":"running","verification_url":url,"awaiting_code":true}}}));
    app.sign_in_json("backend-sign-in:read:codex", &waiting);
    assert_eq!(app.backend_sign_in("rachel", "codex"), Some(SignInState::NeedsCode { url: url.into() }));
}

#[test]
fn a_start_is_over_when_it_was_refused_or_its_connection_is_gone() {
    let mut app = app();
    let create = |app: &mut Engine| app.create_agent("Nova", "/work", "claude", "", "", "", "", "", vec![]);
    assert!(!app.launching());
    assert!(app.start_anonymous_agent("claude", "", ""));
    app.report_error("Something else went wrong");
    assert!(app.launching(), "another error says nothing about the start");
    reconnect(&mut app);
    assert!(!app.launching() && !app.error().is_empty());
    create(&mut app);
    assert!(app.launching());
    app.lifecycle_failure("agent-create:", "refused", 403);
    assert!(!app.launching());
    create(&mut app);
    app.handle_json("agent-create:", &object(json!({"session":"nova"})));
    assert!(app.launching(), "the Host made it, and it is awaited");
}

#[test]
fn a_profile_and_a_search_do_not_load_for_ever() {
    let mut app = app();
    app.search_server_info(&object(json!({"capabilities":{"features":["message_search"]}})));
    app.search_host("words", &Session::new(""));
    app.load_agent_profile("rachel");
    app.handle_json("orchestrator-load", &object(json!({"settings":{"provider":"grok"},"providers":[{"id":"grok"}]})));
    app.load_orchestrator();
    assert!(app.orchestrator_settings().is_empty() && app.orchestrator_providers().is_empty(), "an older answer is not this one's");
    assert!(app.host_search_results().pending && app.profile_prompts_loading() && app.orchestrator_loading());
    reconnect(&mut app);
    let found = app.host_search_results();
    assert!(!found.pending && !found.errors.is_empty());
    assert!(!app.profile_loading() && !app.profile_prompts_loading() && !app.orchestrator_loading());
    assert!(!app.profile_error().is_empty());
}

#[test]
fn nothing_of_the_last_host_shows_in_a_chat_of_the_same_name() {
    let mut app = app();
    app.load_turn_queue("rachel");
    app.queue_json("turn-queue:1:rachel", &object(json!({"items":[{"queue_id":"q1","text":"for A"}]})));
    assert_eq!(app.turn_queue("rachel").len(), 1);
    app.stop_state_event("rachel", &object(json!({"kind":"interrupted","detail":{"source":"user_stop","stop_actor":"user","stop_actor_verified":true}})));
    let (error, action) = retry();
    app.turn_retry("rachel", &error, &action);
    app.start_backend_sign_in("rachel", "codex");
    app.load_agent_profile("rachel");
    app.load_media("rachel");
    assert!(app.start_anonymous_agent("claude", "", ""));
    app.handle_json("contact-create", &object(json!({"session":"newcomer"})));
    assert!(app.check_pending_created(), "A's new agent is awaited");
    app.connect_to_server(B, "token");
    assert_eq!(app.turn_queue_session(), "");
    assert!(app.turn_queue("rachel").is_empty());
    assert!(app.stop_notice("rachel").is_empty());
    assert_eq!(app.turn_retry_state("rachel", "m1", &action.id), None);
    assert_eq!(app.backend_sign_in("rachel", "codex"), None);
    assert_eq!(app.profile_session(), "");
    assert!(app.starting_contact().is_empty() && !app.check_pending_created());
}

#[test]
fn a_failed_read_of_the_rooms_keeps_them() {
    let mut app = app();
    app.apply_agent_conversations(&[json!({"conversation_id":"pair:r1:m1","sessions":["rachel","mike"],"participants":[
        {"session":"rachel","name":"Rachel"},{"session":"mike","name":"Mike"}]})]);
    assert_eq!(app.rooms.len(), 1);
    app.handle_failure("agent-conversations", "gateway", 502);
    assert_eq!(app.rooms.len(), 1);
    app.handle_failure("agent-conversations", "not found", 404);
    assert!(app.rooms.is_empty());
}

#[test]
fn another_hosts_settings_do_not_decide_what_a_message_does() {
    let mut app = app();
    let info = object(json!({"capabilities":{"features":["send_while_busy", "proactive_thinking"]}}));
    app.send_while_working_server_info(&info);
    app.send_while_working_event(clarp_core::send_while_working::EVENT, "", &object(json!({"while_busy":"take_over"})));
    app.set_send_while_working(clarp_core::send_while_working::Mode::StopAndSend);
    app.proactive_server_info(&info);
    app.set_proactive(&[("second_thought_enabled", json!(true))]);
    app.set_base_url(B);

    app.send_while_working_server_info(&info);
    app.proactive_server_info(&info);
    let mut body = json!({});
    app.send_while_working_field(&mut body);
    assert_eq!(body["while_busy"], "steer", "this Host has not said otherwise");
    assert_eq!(app.proactive_settings(), clarp_core::proactive::Settings::default());
}
