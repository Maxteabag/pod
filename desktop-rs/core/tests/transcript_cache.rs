use clarp_core::conversation::{Conversation, LoadKind};
use clarp_core::transcript_cache::TranscriptCache;
use serde_json::json;

fn ids(conversation: &Conversation) -> Vec<String> {
    conversation.rows().iter().map(|m| m.id.clone()).collect()
}

fn log(value: serde_json::Value) -> clarp_core::json::Object {
    value.as_object().cloned().unwrap()
}

#[test]
fn transcript_cache_restores_durable_rows_without_stale_regression() {
    let directory = std::env::temp_dir().join(format!("clarp-transcript-cache-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let mut original = Conversation::default();
    original.open_session("rachel");
    original.apply_log(
        &log(json!({"conversation_id": "conversation-1", "latest_revision": 2, "has_more": true, "turns": [
            {"id": "one", "role": "assistant", "text": "First", "revision": 1},
            {"id": "two", "role": "assistant", "text": "Second", "revision": 2}]})),
        LoadKind::Tail,
    );
    original.add_optimistic("pending", "Do not persist");
    original.mark_delivery_failed("pending");
    original.show_transient_thinking("Rachel");

    let snapshot = original.cache_snapshot();
    assert_eq!(snapshot["turns"].as_array().unwrap().len(), 3, "the failed delivery is kept, the thinking row is not");
    cache.save("https://host-a.example", "rachel", &snapshot).unwrap();
    assert!(cache.load("https://host-b.example", "rachel").is_empty(), "never restored into another Host");

    let mut restored = Conversation::default();
    restored.open_session("rachel");
    assert!(restored.restore_cache_snapshot(&cache.load("https://host-a.example", "rachel")));
    assert_eq!(ids(&restored), ["one", "two", "u-pending"]);
    assert!(restored.rows()[2].delivery_failed);
    assert_eq!(restored.latest_revision(), 2);
    assert!(restored.has_more());

    // A partial or older tail may refresh fields, but must not truncate a
    // fuller cache or move the revision cursor backwards.
    restored.apply_log(
        &log(json!({"conversation_id": "conversation-1", "latest_revision": 1, "turns": [
            {"id": "one", "role": "assistant", "text": "First", "revision": 1}]})),
        LoadKind::Tail,
    );
    assert_eq!(ids(&restored), ["one", "two", "u-pending"]);
    assert_eq!(restored.latest_revision(), 2);

    restored.apply_log(&log(json!({"conversation_id": "", "turns": [], "latest_revision": 0})), LoadKind::Tail);
    assert!(restored.rows().is_empty());
    assert_eq!(restored.conversation_id(), "");
    assert_eq!(restored.latest_revision(), 0);

    cache.remove("https://host-a.example", "rachel");
    assert!(cache.load("https://host-a.example", "rachel").is_empty());
    std::fs::remove_dir_all(directory).ok();
}

#[test]
fn damaged_or_foreign_files_restore_nothing() {
    let directory = std::env::temp_dir().join(format!("clarp-transcript-cache-bad-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let snapshot = log(json!({"turns": [], "latest_revision": 0}));
    cache.save("https://h", "s", &snapshot).unwrap();
    let file = std::fs::read_dir(&directory).unwrap().next().unwrap().unwrap().path();
    std::fs::write(&file, b"{not json").unwrap();
    assert!(cache.load("https://h", "s").is_empty());
    std::fs::write(&file, br#"{"schema": 2, "base_url": "https://h", "session": "s", "snapshot": {"turns": []}}"#).unwrap();
    assert!(cache.load("https://h", "s").is_empty(), "unknown schema");
    assert!(cache.save("https://h", "", &snapshot).is_err());
    std::fs::remove_dir_all(directory).ok();
}

#[test]
fn every_chat_cached_for_a_host_is_listed() {
    let directory = std::env::temp_dir().join(format!("clarp-transcript-cache-all-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    assert!(cache.all("http://a").unwrap().is_empty(), "no folder yet: nothing cached");
    let snapshot = |text: &str| log(json!({"conversation_id": "c", "latest_revision": 1, "has_more": false, "turns": [{"id": "1", "role": "user", "text": text, "revision": 1}]}));
    cache.save("http://a", "rachel", &snapshot("one")).unwrap();
    cache.save("http://a", "mike", &snapshot("two")).unwrap();
    cache.save("http://b", "rachel", &snapshot("elsewhere")).unwrap();
    let roster_snap = log(json!({"agents": [{"session": "rachel", "persona_name": "Rachel"}], "archived_agents": []}));
    cache.save_roster("http://a", &roster_snap).unwrap();
    assert_eq!(cache.load_roster("http://a")["agents"][0]["session"], "rachel");
    assert!(cache.load_roster("http://b").is_empty(), "roster cache is scoped to base_url");
    let chats = cache.all("http://a").unwrap();
    assert_eq!(chats.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["mike", "rachel"], "only this Host's chats, by session (.roster files ignored)");
    assert_eq!(chats[1].1["turns"][0]["text"], "one");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn forgetting_a_host_removes_its_chats_and_agent_list_and_keeps_other_hosts() {
    let directory = std::env::temp_dir().join(format!("clarp-transcript-forget-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let snapshot = log(json!({"conversation_id": "c", "turns": []}));
    cache.save("https://a.example", "rachel", &snapshot).unwrap();
    cache.save("https://a.example", "mike", &snapshot).unwrap();
    cache.save("https://b.example", "rachel", &snapshot).unwrap();
    cache.save_roster("https://a.example", &log(json!({"agents": []}))).unwrap();
    cache.forget_host("https://a.example");
    assert!(cache.all("https://a.example").unwrap().is_empty(), "the Host's chats are gone");
    assert!(cache.load_roster("https://a.example").is_empty(), "its agent list too");
    assert_eq!(cache.all("https://b.example").unwrap().len(), 1, "another Host's chat stays");
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_cached_chat_still_says_why_a_turn_or_a_send_failed() {
    let directory = std::env::temp_dir().join(format!("clarp-cache-reasons-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let mut original = Conversation::default();
    original.open_session("rachel");
    original.apply_log(
        &log(json!({"conversation_id": "c", "latest_revision": 2, "turns": [
            {"id": "a", "role": "assistant", "text": "Done", "revision": 1, "phase": "final", "turn": {"id": "t1"},
             "read_into": {"trace_id": "t0", "at": "start"}},
            {"id": "f", "role": "assistant", "origin": "system", "text": "Failed", "revision": 2, "error": {
                "code": "usage_limit", "key": "error.usage_limit", "text": {"en": "Out of usage.", "nb": "Tomt."},
                "severity": "warning", "detail": "429", "resets_at_ms": 5, "params": {"backend": "claude"},
                "actions": [{"id": "retry_at", "label": {"en": "Try later"}, "at_ms": 5}]}}]})),
        LoadKind::Tail,
    );
    original.add_optimistic("x", "Send me");
    original.mark_delivery_failed_because("x", "Too long for this agent");
    let rows = original.rows().to_vec();
    assert!(rows[1].turn_error.is_some());

    // Both ways a chat is written: the snapshot and the background writer.
    cache.save("host", "snapshot", &original.cache_snapshot()).unwrap();
    cache.writer("host").save_cache_data("rows", &original.cache_data()).unwrap();
    for session in ["snapshot", "rows"] {
        let mut restored = Conversation::default();
        restored.open_session(session);
        assert!(restored.restore_cache_snapshot(&cache.load("host", session)));
        for (kept, row) in restored.rows().iter().zip(&rows) {
            assert_eq!(kept.turn_error, row.turn_error, "{session}");
            assert_eq!((&kept.phase, &kept.turn), (&row.phase, &row.turn), "{session}");
            assert_eq!((&kept.read_into, &kept.read_into_at), (&row.read_into, &row.read_into_at), "{session}");
            assert_eq!(kept.delivery_error, row.delivery_error, "{session}");
        }
        assert_eq!(restored.rows()[2].delivery_error, "Too long for this agent");
    }
    std::fs::remove_dir_all(directory).ok();
}

#[test]
fn a_saved_chat_remembers_whose_failed_message_it_was() {
    let directory = std::env::temp_dir().join(format!("clarp-cache-senders-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let mut original = Conversation::default();
    original.open_session("rachel");
    original.apply_log(&log(json!({"conversation_id": "c", "latest_revision": 0, "turns": []})), LoadKind::Tail);
    for (id, agent) in [("agents", true), ("persons", false)] {
        original.add_optimistic_for(id, "Send me", agent);
        original.mark_delivery_failed(id);
    }
    // What the Host lists in between changes nothing about them.
    let listed = log(json!({"conversation_id": "c", "latest_revision": 1, "turns": [
        {"id": "a", "role": "assistant", "text": "Hello", "revision": 1}]}));
    original.apply_log(&listed, LoadKind::Delta);

    // Both ways a chat is written: the snapshot and the background writer.
    cache.save("host", "snapshot", &original.cache_snapshot()).unwrap();
    cache.writer("host").save_cache_data("rows", &original.cache_data()).unwrap();
    let mut chats = vec![original];
    for session in ["snapshot", "rows"] {
        let mut restored = Conversation::default();
        restored.open_session(session);
        assert!(restored.restore_cache_snapshot(&cache.load("host", session)));
        chats.push(restored);
    }
    for chat in chats {
        assert!(chat.was_sent_for_agent("u-agents"));
        assert!(!chat.was_sent_for_agent("u-persons"));
        assert!(!chat.was_sent_for_agent("a") && !chat.was_sent_for_agent("nowhere"));
    }
    std::fs::remove_dir_all(directory).ok();
}

#[test]
fn a_cached_chat_keeps_a_replys_versions_and_what_wrote_a_message() {
    let directory = std::env::temp_dir().join(format!("clarp-cache-edits-{}", std::process::id()));
    let cache = TranscriptCache::new(&directory);
    let mut original = Conversation::default();
    original.open_session("rachel");
    original.apply_log(
        &log(json!({"conversation_id": "c", "latest_revision": 3, "turns": [
            {"id": "a", "role": "assistant", "text": "Third", "revision": 1, "edited_at_ms": 200, "edit_history": [
                {"text": "First \"quoted\"\n\nline", "edited_at_ms": 100, "reason": "Wrong year"},
                {"text": "Second", "edited_at_ms": 200, "reason": ""}]},
            {"id": "p", "role": "assistant", "origin": "system", "text": "Found it", "revision": 2, "proactive": "deep_research"},
            {"id": "n", "role": "assistant", "text": "Plain", "revision": 3}]})),
        LoadKind::Tail,
    );
    let rows = original.rows().to_vec();
    assert_eq!(rows[0].edit_history.len(), 2);

    // Both ways a chat is written: the snapshot and the background writer.
    let snapshot = original.cache_snapshot();
    assert!(snapshot["turns"][2].get("edit_history").is_none(), "a row without corrections carries no empty history");
    cache.save("host", "snapshot", &snapshot).unwrap();
    cache.writer("host").save_cache_data("rows", &original.cache_data()).unwrap();
    for session in ["snapshot", "rows"] {
        let mut restored = Conversation::default();
        restored.open_session(session);
        assert!(restored.restore_cache_snapshot(&cache.load("host", session)));
        assert_eq!(restored.rows().len(), rows.len());
        for (kept, row) in restored.rows().iter().zip(&rows) {
            assert_eq!((kept.edited_at_ms, &kept.edit_history, &kept.proactive), (row.edited_at_ms, &row.edit_history, &row.proactive), "{session}");
        }
    }
    std::fs::remove_dir_all(directory).ok();
}
