//! Conversation and Session views against the fake Host (#702, feature
//! `chat_view`): a chat's own choice is written to its Host, another
//! device's choice replaces it, a refusal keeps it here and says so, and C
//! shows the chat the other way.

mod common;

use clarp_core::chat_key::Session;
use clarp_core::transcript_cache::TranscriptCache;
use clarp_engine::Engine;
use common::{Driver, Host};
use serde_json::{Value, json};

#[test]
fn a_chats_view_is_written_kept_given_way_and_refused() {
    let host = Host::start("chat-view");
    host.control("/__control/chat-view", json!({"on": true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("the feature", |e| e.chat_view_offered("rachel"));
    assert_eq!(e_view(&d), "session", "a chat follows Settings: Session");

    // C: the other view, as the chat's own choice, written to the Host.
    assert!(d.engine.toggle_chat_view("rachel"));
    assert_eq!(e_view(&d), "conversation", "it shows at once");
    d.until("the write", |_| !host.requests("POST", "/agent-chat-view").is_empty());
    assert_eq!(host.requests("POST", "/agent-chat-view")[0]["body"], json!({"session": "rachel", "chat_view": "conversation"}));
    d.settle(std::time::Duration::from_millis(300));
    assert_eq!(d.engine.chat_view_menu_value("rachel"), "conversation", "the echo of its own write keeps it");

    // Another device chooses Session: this device's own choice gives way.
    host.control("/__control/event", json!({"type": "agent-roster", "kind": "chat_view", "session": "rachel", "chat_view": "session"}));
    d.until("another device's choice", |e| e.chat_view_menu_value("rachel") == "default");

    // A refused write keeps the choice on this device and says so.
    host.control("/__control/chat-view", json!({"refuse": true}));
    d.engine.set_chat_view("rachel", "conversation");
    d.until("the refusal", |e| e.error() == "Saved only on this computer.");
    assert_eq!(e_view(&d), "conversation");
    assert_eq!(d.engine.chat_view_menu_value("rachel"), "conversation");
}

#[test]
fn without_the_feature_nothing_changes() {
    let host = Host::start("chat-view-off");
    let mut d = Driver::new(&host.base);
    d.connect();
    assert!(!d.engine.toggle_chat_view("rachel"));
    d.engine.set_chat_view("rachel", "conversation");
    d.settle(std::time::Duration::from_millis(200));
    assert_eq!(e_view(&d), "session");
    assert!(host.requests("POST", "/agent-chat-view").is_empty());
}

fn e_view(d: &Driver) -> &'static str {
    d.engine.chat_view("rachel")
}

/// A Host that newly lists `conversation_view_grows`: its cached chats are
/// dropped and read afresh, once; a Host already read so keeps its cache.
#[test]
fn a_host_whose_conversation_view_grows_has_its_cached_chats_read_afresh_once() {
    let host = Host::start("view-grows");
    host.control("/__control/chat-view", json!({"on": true, "grows": true}));
    let dir = std::env::temp_dir().join(format!("clarp-grows-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = TranscriptCache::new(&dir);
    let base = clarp_core::settings::normalized_base_url(&host.base);
    let snapshot = json!({"turns": [{"id": "old", "role": "assistant", "text": "cached"}], "conversation_id": "c"});
    cache.save(&base, "rachel", snapshot.as_object().unwrap()).unwrap();
    let mut d = Driver::with_transcript_cache(&host.base, &dir);
    d.connect();
    d.until("the Host's features are read", |e| e.settings().boolean(&format!("chatView/growsRead/{base}"), false));
    assert!(cache.load(&base, "rachel").get("turns").and_then(|t| t.as_array()).is_none_or(|t| t.iter().all(|r| r["id"] != "old")),
        "the chat cached before is not kept as it was");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `helper_conversation` (contract 175) reads the chats held from before
/// afresh once too, recorded apart from `conversation_view_grows`.
#[test]
fn a_host_that_shows_helpers_conversations_has_its_cached_chats_read_afresh_once() {
    let host = Host::start("helper-conversation");
    host.control("/__control/chat-view", json!({"on": true, "helper": true}));
    let dir = std::env::temp_dir().join(format!("clarp-helper-conv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = TranscriptCache::new(&dir);
    let base = clarp_core::settings::normalized_base_url(&host.base);
    let snapshot = json!({"turns": [{"id": "old", "role": "assistant", "text": "cached"}], "conversation_id": "c"});
    cache.save(&base, "rachel", snapshot.as_object().unwrap()).unwrap();
    let mut d = Driver::with_transcript_cache(&host.base, &dir);
    d.connect();
    d.until("the Host's features are read", |e| e.settings().boolean(&format!("chatView/helperConversationRead/{base}"), false));
    assert!(!d.engine.settings().boolean(&format!("chatView/growsRead/{base}"), false), "each feature is recorded on its own");
    assert!(cache.load(&base, "rachel").get("turns").and_then(|t| t.as_array()).is_none_or(|t| t.iter().all(|r| r["id"] != "old")),
        "the chat cached before is not kept as it was");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn casual_view_posts_casual_and_requests_log_with_view_casual() {
    let host = Host::start("chat-view-casual");
    host.control("/__control/chat-view", json!({"on": true, "casual": true}));
    host.control(
        "/__control/turns",
        json!({
            "session": "rachel",
            "turns": [
                {"id": "u-1", "role": "user", "text": "Status?", "revision": 1, "view": "conversation"},
                {"id": "w-1", "role": "assistant", "text": "", "revision": 2, "view": "session"},
                {"id": "f-1", "role": "assistant", "text": "Ready.", "revision": 3, "view": "conversation", "session_rows": 1}
            ]
        }),
    );
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("casual feature", |e| e.casual_view_offered("rachel"));
    d.engine.select(&Session::new("rachel"));
    d.until("initial log", |e| e.conversation("rachel").is_some_and(|c| !c.rows().is_empty()));

    // Pick Casual for the chat: posts chat_view: "casual" and reloads /log?view=casual.
    d.engine.set_chat_view("rachel", "casual");
    assert_eq!(d.engine.chat_view("rachel"), "casual");
    assert!(d.engine.chat_view_conversation("rachel"));
    d.until("casual write", |_| {
        host.requests("POST", "/agent-chat-view")
            .iter()
            .any(|r| r["body"] == json!({"session": "rachel", "chat_view": "casual"}))
    });
    d.until("casual log request", |_| {
        host.requests("GET", "/log")
            .iter()
            .any(|r| r["query"]["session"] == "rachel" && r["query"]["view"] == "casual")
    });
    d.until("casual rows loaded", |e| {
        e.conversation("rachel").is_some_and(|c| {
            !c.rows().is_empty() && c.rows().iter().all(|row| row.view == "casual")
        })
    });

    // Show work reads what this view leaves out.
    d.engine.load_work(&Session::new("rachel"), "f-1");
    d.until("the turn's work", |e| ids(e) == ["u-1", "w-1", "f-1"]);
    assert!(!d.engine.can_read_whole("rachel"), "Casual is always read so");

    // Switching back to Session reloads the full log without view=casual.
    let before_logs = host.requests("GET", "/log").len();
    d.engine.set_chat_view("rachel", "session");
    d.until("session reload", |_| {
        host.requests("GET", "/log")[before_logs..]
            .iter()
            .any(|r| r["query"]["session"] == "rachel" && r["query"].get("view").is_none())
    });
}

#[test]
fn casual_view_falls_back_to_conversation_on_older_host_without_casual_view() {
    let host = Host::start("chat-view-casual-fallback");
    host.control("/__control/chat-view", json!({"on": true, "casual": false}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("chat_view feature", |e| e.chat_view_offered("rachel"));
    assert!(!d.engine.casual_view_offered("rachel"));
    d.engine.select(&Session::new("rachel"));
    d.until("initial log", |e| e.conversation("rachel").is_some_and(|c| !c.rows().is_empty()));

    // Choosing Casual on an older Host falls back to conversation for both /agent-chat-view and /log.
    d.engine.set_chat_view("rachel", "casual");
    assert_eq!(d.engine.chat_view("rachel"), "conversation");
    assert!(d.engine.chat_view_conversation("rachel"));
    d.until("fallback write", |_| {
        host.requests("POST", "/agent-chat-view")
            .iter()
            .any(|r| r["body"] == json!({"session": "rachel", "chat_view": "conversation"}))
    });
    d.until("fallback log request", |_| {
        host.requests("GET", "/log")
            .iter()
            .any(|r| r["query"]["session"] == "rachel" && r["query"]["view"] == "conversation")
    });
}

fn ids(engine: &Engine) -> Vec<&str> {
    engine.conversation("rachel").map(|c| c.rows().iter().map(|row| row.id.as_str()).collect()).unwrap_or_default()
}

/// `said` messages of the person's own, the work and the answer of a turn,
/// and the newest 700 rows, which two agents wrote to each other.
fn between_agents(host: &Host, said: usize) {
    let mut rows: Vec<Value> = (0..said).map(|n| json!({"id": format!("u-{n}"), "role": "user", "text": "Is the build green?", "view": "conversation"})).collect();
    rows.push(json!({"id": "w-1", "role": "assistant", "text": "Reading the log.", "view": "session"}));
    rows.push(json!({"id": "f-1", "role": "assistant", "text": "It is green.", "view": "conversation", "session_rows": 1}));
    rows.extend((0..700).map(|n| json!({"id": format!("a-{n}"), "role": if n % 2 == 0 { "user" } else { "assistant" }, "text": "Done?",
        "origin": "agent", "audience": "agents", "view": "session"})));
    host.control("/__control/chat-view", json!({"on": true}));
    host.control("/__control/turns", json!({"session": "rachel", "turns": rows}));
}

/// The newest read of the chat: where it begins, and the view it asks for.
fn last_read(host: &Host) -> [Value; 4] {
    let query = host.requests("GET", "/log").pop().unwrap()["query"].clone();
    ["before", "after_revision", "view", "limit"].map(|name| query[name].clone())
}

/// What two agents wrote to each other last can be hundreds of rows, and
/// Conversation view draws none of them. It reads on with what it draws.
#[test]
fn what_is_older_than_hundreds_of_rows_between_agents_is_read_as_the_conversation() {
    let host = Host::start("chat-view-between-agents");
    between_agents(&host, 120);
    let dir = std::env::temp_dir().join(format!("clarp-between-agents-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (cache, base) = (TranscriptCache::new(&dir), clarp_core::settings::normalized_base_url(&host.base));
    let saved = || -> Vec<String> {
        let copy = cache.load(&base, "rachel");
        copy.get("turns").and_then(Value::as_array).into_iter().flatten().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect()
    };
    let rachel = Session::new("rachel");
    let mut d = Driver::with_transcript_cache(&host.base, &dir);
    d.connect();
    d.until("the feature", |e| e.chat_view_offered("rachel"));
    d.engine.set_chat_view("rachel", "conversation");
    d.engine.select(&rachel);
    d.until("its newest page, saved", |e| ids(e).last() == Some(&"a-699") && !e.log_pending("rachel") && saved().len() == 100);
    assert!(!d.engine.can_read_whole("rachel"), "that page is whole");

    d.engine.load_older_conversation(&rachel);
    d.until("what was said with the person", |e| ids(e).contains(&"u-119") && !e.log_pending("rachel"));
    assert_eq!(last_read(&host), [json!("a-600"), Value::Null, json!("conversation"), json!("100")]);
    assert_eq!(ids(&d.engine)[98..102], ["u-119", "f-1", "a-600", "a-601"], "and nothing else");
    assert!(d.engine.can_read_whole("rachel"));
    d.engine.load_older(&rachel);
    d.until("the page before it", |e| ids(e).first() == Some(&"u-0"));
    assert_eq!(last_read(&host)[..3], [json!("u-21"), Value::Null, json!("conversation")], "scrolling up goes on so");

    host.control("/__control/upsert", json!({"session": "rachel", "turns": [{"id": "a-700", "role": "user", "text": "And now?", "view": "session"}]}));
    d.until("what is new", |e| ids(e).last() == Some(&"a-700"));
    assert_eq!(last_read(&host)[2], Value::Null, "is read whole");

    d.engine.load_work(&rachel, "f-1");
    d.until("the turn's work", |e| ids(e).contains(&"w-1"));
    assert_eq!(last_read(&host), [json!("f-1"), Value::Null, Value::Null, json!("21")]);
    assert_eq!(ids(&d.engine)[119..122], ["u-119", "w-1", "f-1"]);
    let reads = host.requests("GET", "/log").len();
    d.engine.load_work(&rachel, "f-1");
    d.settle(clarp_engine::TRANSCRIPT_SAVE_COOLDOWN + std::time::Duration::from_millis(600));
    assert_eq!(host.requests("GET", "/log").len(), reads, "it is here now");
    assert_eq!((saved().len(), saved()[0].as_str()), (100, "a-600"), "a chat with gaps is not saved over the whole copy");

    d.engine.set_chat_view("rachel", "session");
    d.until("Session has no gaps", |e| !e.can_read_whole("rachel"));
    assert_eq!((ids(&d.engine).len(), ids(&d.engine)[0]), (100, "a-601"));
    assert_eq!(last_read(&host)[..3], [Value::Null, Value::Null, Value::Null]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Find leads to a message between agents as well, which Conversation view
/// has left out of what it read.
#[test]
fn a_page_for_a_message_that_was_left_out_begins_at_the_end_of_the_chat() {
    let host = Host::start("chat-view-left-out");
    between_agents(&host, 1);
    let rachel = Session::new("rachel");
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("the feature", |e| e.chat_view_offered("rachel"));
    d.engine.set_chat_view("rachel", "conversation");
    d.engine.select(&rachel);
    d.until("its newest page", |e| ids(e).last() == Some(&"a-699") && !e.log_pending("rachel"));
    d.engine.load_older_conversation(&rachel);
    d.until("what was said with the person", |e| ids(e).first() == Some(&"u-0") && !e.log_pending("rachel"));

    d.engine.load_older_page(&rachel, 500);
    d.until("its newest page once more", |e| ids(e).first() == Some(&"a-600") && !e.log_pending("rachel"));
    assert!(!d.engine.can_read_whole("rachel"));
    d.engine.load_older_page(&rachel, 500);
    d.until("the page with the message", |e| ids(e).contains(&"a-300"));
    assert_eq!(last_read(&host), [json!("a-600"), Value::Null, Value::Null, json!("500")]);
}
