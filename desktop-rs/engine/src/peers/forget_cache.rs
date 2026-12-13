//! Only the blocking cache worker runs. The current-thread runtime never
//! polls a network request or timer, so the tests choose the delivery order.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use clarp_core::conversation::LoadKind;
use clarp_core::settings::Settings;
use clarp_core::transcript_cache::TranscriptCache;
use clarp_net::ApiReply;
use serde_json::json;

use crate::{Config, Engine, EngineRuntime, Message};

const A: &str = "https://a.invalid";
const B: &str = "https://b.invalid";
const ALPHA: &str = "clarp-server:alpha";
const LIMIT: Duration = Duration::from_secs(5);

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("clarp-forget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn engine(&self, url: &str) -> Engine {
        let config = Config {
            base_url: url.into(),
            token: "old".into(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: Some(self.0.clone()),
            form_events: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread().max_blocking_threads(1).enable_all().build().unwrap();
        let runtime = Arc::new(EngineRuntime { runtime, credential_tasks: Default::default() });
        let mut app = Engine::build(config, runtime, Arc::new(|| {}));
        app.reconnect();
        app.set_connecting(false);
        app.set_has_stored_credential(true);
        app
    }

    fn reopen(&self) -> TranscriptCache {
        TranscriptCache::new(&self.0)
    }

    fn assert_empty(&self, key: &str) {
        let cache = self.reopen();
        assert!(cache.load(key, "chat").is_empty());
        assert!(cache.all(key).unwrap().is_empty());
        assert!(cache.load_roster(key).is_empty());
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

// The only blocking worker must pass all earlier submissions to get here.
fn drain(app: &Engine) {
    let (done, wait) = mpsc::channel();
    app.runtime.spawn_blocking(move || done.send(()).unwrap());
    wait.recv_timeout(LIMIT).unwrap();
}

fn pair_again(app: &mut Engine) {
    app.pair_device(A, "123456");
    let tag = format!("pairing:{}", app.api.media_generation());
    app.handle_json(&tag, json!({"device":{"token":"replacement"}}).as_object().unwrap());
    assert_eq!(app.token, "replacement");
}

fn pending(app: &mut Engine, text: &str) -> Message {
    let page = json!({
        "conversation_id": text, "latest_revision": 1,
        "turns": [{"id": "1", "role": "assistant", "text": text, "revision": 1}]
    });
    app.apply_log("chat", page.as_object().unwrap(), LoadKind::Tail);
    assert!(app.cache_save_due.contains("chat"));
    Message::CacheSaveDue { session: "chat".into(), token: app.cache_save_token.clone().unwrap() }
}

#[test]
fn pending_save_cannot_retry_or_consume_a_new_pairings_timer() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    let due = pending(&mut app, "old");
    let old = app.cache_save_token.clone().unwrap();
    app.sender.send(due).unwrap();
    app.forget_credential();
    app.pump();
    app.schedule_cache_save("chat");
    assert!(app.cache_save_token.is_none());
    assert!(app.cache_save_due.is_empty() && app.cache_saved_version.is_empty());
    drain(&app);
    dir.assert_empty(A);
    assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());

    pair_again(&mut app);
    let fresh = pending(&mut app, "new");
    app.reconnect(); // A normal reconnect keeps the current timer.
    for busy in [true, false] {
        if busy {
            app.log_in_flight.insert("chat".into());
        } else {
            app.log_in_flight.remove("chat");
        }
        let held = Arc::strong_count(&old);
        app.sender.send(Message::CacheSaveDue { session: "chat".into(), token: old.clone() }).unwrap();
        app.pump();
        assert_eq!(Arc::strong_count(&old), held, "no retry retains the retired timer");
        assert!(app.cache_save_due.contains("chat") && app.cache_saved_version.is_empty());
    }
    app.sender.send(fresh).unwrap();
    app.pump();
    drain(&app);
    assert_eq!(dir.reopen().load(A, "chat")["turns"][0]["text"], "new");
}

fn dispatch(app: &mut Engine, text: &str) {
    let due = pending(app, text);
    app.sender.send(due).unwrap();
    app.pump();
    assert!(app.cache_saved_version.contains_key("chat"));
    app.apply_snapshot(json!({"agents":[{"session":text}]}).as_object().unwrap());
    assert!(app.roster_saved);
}

#[test]
fn dispatched_chat_and_roster_of_primary_and_dropped_peer_cannot_reappear() {
    let dir = Scratch::new();
    let mut app = dir.engine(B);
    let (release, hold) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    app.runtime.spawn_blocking(move || {
        ready.send(()).unwrap();
        hold.recv_timeout(LIMIT).unwrap();
    });
    started.recv_timeout(LIMIT).unwrap();
    let mut peer = app.peer_engine(A, "old", "alpha");
    peer.reconnect();
    dispatch(&mut peer, "old-peer");
    drop(peer);
    app.connect_to_server(A, "old");
    app.server_id = "alpha".into();
    dispatch(&mut app, "old-primary");
    let mut other = app.peer_engine(B, "other", "beta");
    other.reconnect();
    dispatch(&mut other, "other");
    app.forget_credential();
    release.send(()).unwrap();
    drain(&app);
    dir.assert_empty(A);
    dir.assert_empty(ALPHA);
    let cache = dir.reopen();
    assert_eq!(cache.load("clarp-server:beta", "chat")["turns"][0]["text"], "other");
    assert_eq!(cache.load_roster("clarp-server:beta")["agents"][0]["session"], "other");
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);

    pair_again(&mut app);
    dispatch(&mut app, "fresh");
    drain(&app);
    assert_eq!(cache.load(A, "chat")["turns"][0]["text"], "fresh");
    assert_eq!(cache.load_roster(A)["agents"][0]["session"], "fresh");
}

#[test]
fn active_alias_rejects_its_old_timer_then_saves_without_reconnecting() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    // The primary has a saved identity but has not answered server-info.
    clarp_core::hosts::remember(&mut app.settings, A, "Alpha");
    clarp_core::hosts::set_identity(&mut app.settings, A, "Alpha", "alpha");
    let mut alias = app.peer_engine(B, "alias", "alpha");
    alias.reconnect();
    let old = pending(&mut alias, "old");
    app.forget_credential();
    alias.sender.send(old).unwrap();
    alias.pump();
    assert!(alias.cache_save_due.is_empty() && alias.cache_saved_version.is_empty());
    drain(&app);
    dir.assert_empty(ALPHA);
    dispatch(&mut alias, "current");
    drain(&app);
    assert_eq!(dir.reopen().load(ALPHA, "chat")["turns"][0]["text"], "current");
    assert_eq!(dir.reopen().load_roster(ALPHA)["agents"][0]["session"], "current");
    dir.assert_empty(A);
}

#[test]
fn queued_changed_roster_is_ignored_until_a_fresh_pairing() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    assert!(app.snapshot_in_flight);
    app.snapshot_applied = true;
    app.roster_saved = true;
    app.snapshot_dirty = true;
    let previous = app.api.media_generation();
    let generation = app.snapshot_generation;
    app.sender.send(Message::Reply(app.api.reply_scope(), ApiReply::Json {
        tag: format!("snapshot:{generation}"),
        object: json!({"agents":[{"session":"old"}]}).as_object().unwrap().clone().into(),
    })).unwrap();
    app.sender.send(Message::SnapshotDue(previous)).unwrap();
    app.forget_credential();
    app.pump();
    drain(&app);
    // Also prove the snapshot guard independently of the outer reply scope.
    let stale = json!({"agents":[{"session":"old"}]});
    app.handle_json(&format!("snapshot:{generation}"), stale.as_object().unwrap());
    assert_ne!(app.snapshot_generation, generation);
    assert!(!app.snapshot_applied && !app.snapshot_in_flight && !app.snapshot_dirty && !app.roster_saved);
    assert_eq!(app.snapshot_retry, 0);
    assert!(app.roster().find("old").is_none());
    dir.assert_empty(A);

    pair_again(&mut app);
    app.sender.send(Message::SnapshotDue(previous)).unwrap();
    app.pump();
    assert!(app.snapshot_in_flight && !app.snapshot_dirty);
    let tag = format!("snapshot:{}", app.snapshot_generation);
    app.handle_json(&tag, json!({"agents":[{"session":"fresh"}]}).as_object().unwrap());
    drain(&app);
    assert!(app.snapshot_applied && app.roster().find("fresh").is_some());
    assert_eq!(dir.reopen().load_roster(A)["agents"][0]["session"], "fresh");
}
