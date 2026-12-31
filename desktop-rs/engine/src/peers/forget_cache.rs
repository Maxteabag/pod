//! Only the blocking cache worker runs. The current-thread runtime never
//! polls a network request or timer, so the tests choose the delivery order.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::conversation::LoadKind;
use clarp_core::settings::Settings;
use clarp_core::transcript_cache::TranscriptCache;
use clarp_net::ApiReply;
use serde_json::json;

use crate::{Config, Engine, EngineRuntime, Message};

mod admission;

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

fn hold_worker(app: &Engine) -> mpsc::Sender<()> {
    let (release, hold) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    app.runtime.spawn_blocking(move || {
        ready.send(()).unwrap();
        hold.recv_timeout(LIMIT).unwrap();
    });
    started.recv_timeout(LIMIT).unwrap();
    release
}

fn identify(app: &mut Engine, id: &str) {
    let tag = format!("server-info:{}", app.api.media_generation());
    app.handle_json(&tag, json!({"server_id":id}).as_object().unwrap());
}

// Detached peer fixtures have no primary pump to admit them.
fn admit(peer: &mut Engine, id: &str) {
    identify(peer, id);
    peer.admit_peer_cache();
}

fn page(text: &str) -> clarp_core::json::Object {
    json!({
        "conversation_id":"same", "latest_revision":1,
        "turns":[{"id":text, "role":"assistant", "text":text, "revision":1}]
    }).as_object().unwrap().clone()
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
    let release = hold_worker(&app);
    let mut peer = app.peer_engine(A, "old", "alpha");
    peer.reconnect();
    admit(&mut peer, "alpha");
    dispatch(&mut peer, "old-peer");
    drop(peer);
    app.connect_to_server(A, "old");
    app.server_id = "alpha".into();
    dispatch(&mut app, "old-primary");
    let mut other = app.peer_engine(B, "other", "beta");
    other.reconnect();
    admit(&mut other, "beta");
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
    admit(&mut alias, "alpha");
    let old = pending(&mut alias, "old");
    app.forget_credential();
    alias.sender.send(old).unwrap();
    alias.pump();
    assert!(alias.cache_save_due.is_empty() && alias.cache_saved_version.is_empty());
    alias.apply_log("chat", &page("partial"), LoadKind::Delta);
    assert!(alias.cache_save_due.is_empty() && alias.conversations["chat"].needs_fresh_log());
    drain(&app);
    dir.assert_empty(ALPHA);
    dispatch(&mut alias, "current");
    drain(&app);
    assert_eq!(dir.reopen().load(ALPHA, "chat")["turns"][0]["text"], "current");
    assert_eq!(dir.reopen().load_roster(ALPHA)["agents"][0]["session"], "current");
    dir.assert_empty(A);
}

#[test]
fn forgotten_rows_cannot_be_reindexed_or_saved_after_a_refused_replacement() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    app.apply_log("chat", &page("retired"), LoadKind::Tail);
    app.with_conversation("chat", |chat| {
        chat.add_optimistic("old", "retired echo");
        chat.confirm_delivery("old");
    });
    assert_eq!(app.search_messages("retired", 10).hits.len(), 2);
    drain(&app);
    app.forget_credential();
    assert!(app.search_messages("retired", 10).hits.is_empty());
    assert!(app.chat_find_results("chat", "retired").ids.is_empty());

    pair_again(&mut app);
    let writer = app.cache_save_token.clone().unwrap();
    app.open_log(&Session::new("chat"));
    assert!(app.conversations["chat"].loading(), "a full page was requested");
    app.apply_log("chat", json!({"replace_required":true}).as_object().unwrap(), LoadKind::Delta);
    app.handle_failure("log-replace:chat", "refused", 403);
    app.schedule_cache_save("chat");
    assert!(app.cache_save_due.is_empty());
    app.cache_save_due("chat", writer.clone());
    drain(&app);
    app.pump();
    assert!(app.search_messages("retired", 10).hits.is_empty());
    dir.assert_empty(A);

    // A tail with the very same conversation id and revision must still
    // replace everything from before Forget, including a confirmed echo.
    app.with_conversation("chat", |chat| {
        chat.add_optimistic("new", "new echo");
        chat.confirm_delivery("new");
    });
    app.apply_log("chat", &page("current"), LoadKind::Tail);
    app.cache_save_due("chat", writer);
    drain(&app);
    let copy = dir.reopen().load(A, "chat");
    let turns = copy["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["text"], "current");
    assert_eq!(turns[1]["text"], "new echo");
    assert_eq!(app.search_messages("current", 10).hits.len(), 1);
    assert!(app.search_messages("retired", 10).hits.is_empty());
}

#[test]
fn credential_rotation_retires_queued_writes_without_forgetting_files() {
    for managed in [false, true] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        let cache = dir.reopen();
        cache.save(A, "chat", &page("offline")).unwrap();
        cache.save(A, "cold", &page("offline")).unwrap();
        cache.save(B, "chat", &page("other")).unwrap();
        let release = hold_worker(&app);
        let due = pending(&mut app, "retired");
        let old = app.cache_save_token.clone().unwrap();
        app.cache_save_due("chat", old.clone());
        let delayed = pending(&mut app, "second");
        app.cache_roster(json!({"agents":[{"session":"retired"}]}).as_object().unwrap(), true);
        if managed {
            app.connect_managed_host(A, "rotated", "Alpha", "Example");
        } else {
            app.connect_to_server(A, "rotated");
        }
        assert!(old.is_retired());
        app.open_log(&Session::new("cold"));
        assert!(app.conversations["cold"].is_empty());
        app.sender.send(due).unwrap();
        release.send(()).unwrap();
        drain(&app);
        app.pump();
        assert!(app.cache_save_due.is_empty() && app.cache_saved_version.is_empty());
        assert_eq!(cache.load(A, "chat"), page("offline"));
        assert!(cache.load_roster(A).is_empty());
        assert_eq!(cache.load(B, "chat"), page("other"));
        assert!(app.search_messages("offline", 10).hits.is_empty());
        drain(&app);
        app.pump();
        assert!(app.search_messages("offline", 10).hits.is_empty());

        let fresh = pending(&mut app, "fresh");
        app.sender.send(delayed).unwrap();
        app.pump();
        assert!(app.cache_save_due.contains("chat"), "the old timer left the new one alone");
        app.sender.send(fresh).unwrap();
        app.pump();
        drain(&app);
        app.evict_conversation("chat");
        app.open_log(&Session::new("chat"));
        assert_eq!(app.conversations["chat"].rows()[0].text, "fresh");
        assert!(!app.conversations["chat"].loading(), "a current copy still opens with a delta");

        // Return offline with each credential. The untouched file still
        // belongs to the first, and the rewritten one to the second.
        for (credential, visible, hidden, text) in [
            ("old", "cold", "chat", "offline"),
            ("rotated", "chat", "cold", "fresh"),
        ] {
            app.connect_to_server(B, "other");
            app.connect_to_server(A, credential);
            app.roster.apply_snapshot(json!({"agents":[{"session":"chat"},{"session":"cold"}]}).as_object().unwrap());
            assert!(app.search_messages("offline", 10).cache_reading);
            drain(&app);
            app.pump();
            assert_eq!(app.search_messages(text, 10).hits[0].session, visible);
            assert_eq!(app.search_messages(text, 10).cached_chats, 1);
            app.open_log(&Session::new(visible));
            app.open_log(&Session::new(hidden));
            assert_eq!(app.conversations[visible].rows()[0].text, text);
            assert!(app.conversations[hidden].is_empty());
        }
    }
}

#[test]
fn a_new_server_at_the_same_address_never_saves_an_old_pending_echo() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    identify(&mut app, "alpha");
    let old = pending(&mut app, "old");
    app.with_conversation("chat", |chat| chat.add_optimistic("waiting", "old echo"));
    app.request_delta("chat");
    let generation = app.api.media_generation();
    identify(&mut app, "beta");
    assert_eq!(app.api.media_generation(), generation);
    app.handle_failure("log-delta:chat", "obsolete", 403);
    assert!(app.conversations["chat"].loading() && app.conversations["chat"].error().is_empty());
    app.apply_log("chat", &page("current"), LoadKind::Replace);
    assert!(app.conversations["chat"].rows().iter().any(|row| row.pending));
    app.with_conversation("chat", |chat| chat.confirm_delivery("waiting"));
    app.sender.send(old).unwrap();
    app.pump();
    app.schedule_cache_save("chat");
    assert!(app.cache_save_due.is_empty());
    app.request_delta("chat");
    assert!(app.conversations["chat"].loading());
    app.apply_log("chat", &page("current"), LoadKind::Replace);
    let writer = app.cache_save_token.clone().unwrap();
    app.cache_save_due("chat", writer);
    drain(&app);
    let copy = dir.reopen().load(A, "chat");
    assert_eq!(copy["turns"].as_array().unwrap().len(), 1);
    assert_eq!(copy["turns"][0]["text"], "current");
}

#[test]
fn peer_reads_offline_but_publishes_only_after_confirming_its_id() {
    let dir = Scratch::new();
    let app = dir.engine(B);
    let cache = dir.reopen();
    cache.save(ALPHA, "chat", &page("offline")).unwrap();
    let mut peer = app.peer_engine(A, "old", "alpha");
    peer.reconnect();
    let read = hold_search(&mut peer);
    peer.sender.send(read).unwrap();
    peer.pump();
    assert_eq!(peer.search_messages("offline", 10).hits[0].id, "offline");
    peer.open_log(&Session::new("chat"));
    assert_eq!(peer.conversations["chat"].rows()[0].text, "offline");
    peer.apply_log("chat", &page("newer"), LoadKind::Delta);
    peer.apply_log("chat", &page("newer"), LoadKind::Tail); // the cache order check
    peer.apply_snapshot(json!({"agents":[{"session":"chat","head_revision":1}]}).as_object().unwrap());
    drain(&peer);
    assert!(peer.cache_save_due.is_empty() && !peer.roster_saved);
    assert_eq!(cache.load(ALPHA, "chat"), page("offline"));
    assert!(cache.load_roster(ALPHA).is_empty());

    admit(&mut peer, "alpha");
    assert!(peer.cache_save_due.contains("chat"));
    let writer = peer.cache_save_token.clone().unwrap();
    peer.cache_save_due("chat", writer);
    drain(&peer);
    assert_eq!(cache.load(ALPHA, "chat")["turns"][1]["text"], "newer");
    assert_eq!(cache.load_roster(ALPHA)["agents"][0]["session"], "chat");
    dir.assert_empty(A);
}

#[test]
fn first_peer_identity_owns_the_early_roster_and_forget_cancels_an_alias_waiting_for_proof() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    let mut peer = app.peer_engine(B, "alias", "");
    peer.reconnect();
    let roster = json!({"agents":[{"session":"early"}]});
    peer.apply_snapshot(roster.as_object().unwrap());
    assert!(peer.cache_writer().is_none());
    admit(&mut peer, "alpha");
    drain(&peer);
    dir.assert_empty(B);
    assert_eq!(dir.reopen().load_roster(ALPHA), *roster.as_object().unwrap());

    peer.reconnect();
    identify(&mut peer, "");
    peer.apply_snapshot(json!({"agents":[{"session":"unknown"}]}).as_object().unwrap());
    assert!(peer.cache_writer().is_none());
    drain(&peer);
    assert_eq!(dir.reopen().load_roster(ALPHA), *roster.as_object().unwrap());

    peer.reconnect();
    peer.apply_snapshot(roster.as_object().unwrap());
    peer.apply_log("chat", &page("before"), LoadKind::Tail);
    app.server_id = "alpha".into();
    app.forget_credential();
    admit(&mut peer, "alpha");
    drain(&peer);
    assert!(peer.cache_save_due.is_empty() && !peer.roster_saved);
    dir.assert_empty(ALPHA);
}

#[test]
fn replacing_one_peer_retires_its_workers_and_forget_fences_the_new_alias_snapshot() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    for (url, label) in [(A, "primary"), (B, "alias")] {
        clarp_core::hosts::remember(&mut app.settings, url, label);
        clarp_core::hosts::set_identity(&mut app.settings, url, "", "alpha");
    }
    app.peers.enabled = true;
    let cache = dir.reopen();
    cache.save(ALPHA, "cold", &page("first only")).unwrap();
    app.set_peer_credential(B, "first");
    let release = hold_worker(&app);
    identify(&mut app.peers.list[0].engine, "alpha");
    app.pump();
    dispatch(&mut app.peers.list[0].engine, "retired");
    app.set_peer_credential(B, "second");
    release.send(()).unwrap();
    drain(&app);
    assert!(cache.load(ALPHA, "chat").is_empty() && cache.load_roster(ALPHA).is_empty());
    assert_eq!(cache.load(ALPHA, "cold"), page("first only"));

    let peer = &mut app.peers.list[0].engine;
    peer.open_log(&Session::new("cold"));
    assert!(peer.conversations["cold"].is_empty());
    identify(peer, "alpha");
    assert!(peer.snapshot_in_flight);
    peer.sender.send(Message::Reply(peer.api.reply_scope(), ApiReply::Json {
        tag: format!("snapshot:{}", peer.snapshot_generation),
        object: json!({"agents":[{"session":"retired"}]}).as_object().unwrap().clone().into(),
    })).unwrap();
    app.forget_credential();
    app.pump();
    drain(&app);
    dir.assert_empty(ALPHA);
    let peer = &mut app.peers.list[0].engine;
    assert!(peer.roster.find("retired").is_none());
    dispatch(peer, "current");
    drain(&app);
    assert_eq!(dir.reopen().load(ALPHA, "chat")["turns"][0]["text"], "current");
}

#[test]
fn a_changed_peer_id_rebinds_before_publication_and_the_new_primary_can_forget_it() {
    let dir = Scratch::new();
    let mut app = dir.engine(B);
    let cache = dir.reopen();
    let prior = "clarp-server:former";
    cache.save(prior, "chat", &page("offline")).unwrap();
    clarp_core::hosts::remember(&mut app.settings, A, "A");
    clarp_core::hosts::set_identity(&mut app.settings, A, "", "former");
    app.peers.enabled = true;
    app.set_peer_credential(A, "old");
    let peer = &mut app.peers.list[0].engine;
    peer.open_log(&Session::new("chat"));
    peer.apply_log("chat", &page("early"), LoadKind::Delta);
    peer.apply_snapshot(json!({"agents":[{"session":"early"}]}).as_object().unwrap());
    peer.request_tail("chat", false);
    let generation = peer.snapshot_generation;
    identify(peer, "alpha");
    assert_eq!(peer.snapshot_generation, generation, "a second GET here would join the old one");
    assert!(peer.retiring_snapshot());
    peer.handle_json("log-tail:chat", &page("delayed"));
    peer.handle_json(&format!("snapshot:{generation}"), json!({"agents":[{"session":"delayed"}]}).as_object().unwrap());
    assert!(peer.snapshot_in_flight && peer.snapshot_generation > generation);
    app.pump();
    drain(&app);
    assert_eq!(app.saved_hosts().iter().find(|host| host.url == A).unwrap().server_id, "alpha");
    assert_eq!(cache.load(prior, "chat"), page("offline"));
    assert!(cache.load_roster(prior).is_empty());
    dir.assert_empty(ALPHA);

    let peer = &mut app.peers.list[0].engine;
    assert_eq!(peer.cache_key, ALPHA);
    assert!(peer.cache_save_due.is_empty() && peer.conversations["chat"].needs_fresh_log());
    peer.apply_log("chat", &page("verified"), LoadKind::Replace);
    let writer = peer.cache_save_token.clone().unwrap();
    peer.cache_save_due("chat", writer);
    drain(peer);
    assert_eq!(cache.load(ALPHA, "chat")["turns"].as_array().unwrap().len(), 1);
    assert_eq!(cache.load(ALPHA, "chat")["turns"][0]["text"], "verified");
    let release = hold_worker(peer);
    dispatch(peer, "queued");
    app.connect_to_server(A, "old");
    app.forget_credential();
    release.send(()).unwrap();
    drain(&app);
    dir.assert_empty(A);
    dir.assert_empty(ALPHA);
    assert_eq!(cache.load(prior, "chat"), page("offline"));
    assert!(cache.load_roster(prior).is_empty());
}

#[test]
fn a_changed_peer_also_drains_a_conditional_hit_or_failure_before_retrying() {
    for not_modified in [true, false] {
        let dir = Scratch::new();
        let app = dir.engine(B);
        let mut peer = app.peer_engine(A, "old", "former");
        peer.reconnect();
        let old = format!("snapshot:{}", peer.snapshot_generation);
        peer.snapshot_applied = true;
        admit(&mut peer, "alpha");
        if not_modified {
            peer.handle_not_modified(&old);
        } else {
            peer.handle_failure(&old, "obsolete", 503);
        }
        assert!(!peer.retiring_snapshot() && peer.snapshot_in_flight && !peer.snapshot_applied);
        assert_eq!(peer.snapshot_retry, 0);
        let fresh = format!("snapshot:{}", peer.snapshot_generation);
        assert_ne!(fresh, old);
        peer.handle_json(&fresh, json!({"agents":[{"session":"current"}]}).as_object().unwrap());
        drain(&peer);
        assert_eq!(dir.reopen().load_roster(ALPHA)["agents"][0]["session"], "current");
        dir.assert_empty("clarp-server:former");
    }
}

fn hold_search(app: &mut Engine) -> Message {
    app.roster.apply_snapshot(json!({"agents":[{"session":"chat"}]}).as_object().unwrap());
    assert!(app.search_messages("needle", 10).cache_reading);
    drain(app);
    app.receiver.try_iter().find(|m| matches!(m, Message::SearchCache { .. })).unwrap()
}

#[test]
fn delayed_cache_results_and_errors_cannot_finish_a_different_read() {
    for same_address in [false, true] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        let cache = dir.reopen();
        cache.save(A, "chat", &page("needle retired")).unwrap();
        let old = hold_search(&mut app);
        let Message::SearchCache { read, .. } = &old else { unreachable!() };
        let error = Message::SearchCache { read: read.clone(), chats: Err("obsolete error".into()) };
        if same_address {
            app.forget_credential();
            // Simulate bytes still readable after a failed unlink.
            cache.save(A, "chat", &page("needle leftover")).unwrap();
            assert!(app.search_messages("needle", 10).hits.is_empty());
            app.connect_to_server(A, "old");
        } else {
            app.connect_to_server(B, "other");
        }
        app.apply_log("chat", &page("needle current"), LoadKind::Tail);
        let writer = app.cache_save_token.clone().unwrap();
        app.cache_save_due("chat", writer);
        drain(&app);
        app.evict_conversation("chat");
        let fresh = hold_search(&mut app);
        app.sender.send(error).unwrap();
        app.sender.send(old).unwrap();
        app.pump();
        let waiting = app.search_messages("needle", 10);
        assert!(waiting.cache_reading && waiting.cache_error.is_empty() && waiting.hits.is_empty());
        app.sender.send(fresh).unwrap();
        app.pump();
        let found = app.search_messages("needle", 10);
        assert!(!found.cache_reading && found.cache_error.is_empty());
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].id, "needle current");
        app.forget_credential();
        assert!(app.search_messages("needle", 10).hits.is_empty());
    }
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

#[test]
fn a_retired_write_does_not_hide_the_previous_credentials_unchanged_copy() {
    let scratch = Scratch::new();
    let mut app = scratch.engine(A);
    let saved = page("original");
    scratch.reopen().save(A, "chat", &saved).unwrap();
    app.connect_to_server(A, "rotated");
    let release = hold_worker(&app);
    let due = pending(&mut app, "new");
    app.sender.send(due).unwrap();
    app.pump();
    assert!(app.cache_saved_version.contains_key("chat"));
    assert!(!app.cache_readable("chat"));
    app.connect_to_server(A, "old");
    assert!(!app.cache_readable("chat"), "a worker still owns a proposal");
    release.send(()).unwrap();
    drain(&app);
    assert_eq!(scratch.reopen().load(A, "chat"), saved);
    assert!(app.cache_readable("chat"));
    app.evict_conversation("chat");
    app.open_log(&Session::new("chat"));
    assert_eq!(app.conversations["chat"].rows()[0].text, "original");
    app.connect_to_server(A, "rotated");
    assert!(!app.cache_readable("chat"));
}

#[test]
fn repeated_peer_reconnects_preserve_a_verified_save_until_identity_returns() {
    let dir = Scratch::new();
    let app = dir.engine(A);
    let mut peer = app.peer_engine(B, "peer", "alpha");
    peer.reconnect();
    admit(&mut peer, "alpha");
    let _earlier = pending(&mut peer, "verified");
    for _ in 0..2 {
        peer.reconnect();
        assert!(!peer.cache_save_due.contains("chat"));
        peer.evict_inactive_conversations(0);
        assert!(peer.conversations.contains_key("chat"));
        assert!(peer.cache_writer().is_none());
    }
    admit(&mut peer, "alpha");
    assert!(peer.cache_save_due.contains("chat"));
    let writer = peer.cache_save_token.clone().unwrap();
    peer.cache_save_due("chat", writer);
    drain(&peer);
    assert_eq!(dir.reopen().load(ALPHA, "chat")["turns"][0]["text"], "verified");
}

#[test]
fn same_address_lookup_resumes_only_a_matching_verified_save() {
    for (credential, id, saved) in [("old", "alpha", true), ("new", "alpha", false), ("old", "other", false)] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        identify(&mut app, "alpha");
        let old = pending(&mut app, "resident");
        app.retire_for_lookup();
        assert!(app.cache_save_due.is_empty());
        assert!(app.protected_conversation_sessions().contains("chat"));
        app.credential_looked_up(A, credential.to_owned());
        app.sender.send(old).unwrap();
        app.pump();
        assert!(app.cache_save_due.is_empty());
        identify(&mut app, id);
        assert_eq!(app.cache_save_due.contains("chat"), saved);
    }
}

#[test]
fn a_reverified_visible_chat_requests_a_full_page_even_at_the_same_head() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    identify(&mut app, "alpha");
    app.roster.apply_snapshot(json!({"agents":[{"session":"chat","head_revision":1,
        "conversation_id":"same"}]}).as_object().unwrap());
    app.selected = Session::new("chat");
    app.apply_log("chat", &page("previous"), LoadKind::Tail);
    app.apply_log("hidden", &page("other"), LoadKind::Tail);
    app.connect_to_server(A, "new");
    assert!(app.conversations["chat"].needs_fresh_log());
    identify(&mut app, "alpha");
    assert!(app.log_in_flight.contains("chat"));
    assert!(!app.log_in_flight.contains("hidden"));
    assert!(!app.pending_log_mode.contains_key("chat"));
    app.handle_json("log-replace:chat", &page("current"));
    assert!(!app.conversations["chat"].needs_fresh_log());
    assert_eq!(app.conversations["chat"].rows()[0].text, "current");
    assert!(app.cache_save_due.contains("chat"));
}

#[test]
fn hover_and_send_cannot_carry_a_snapshot_or_clock_to_a_replacement_host() {
    use clarp_core::{protocol::Agent, roster::Roster};
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    identify(&mut app, "old-host");
    app.connected = true;
    app.selected = Session::new("other");
    app.roster = Roster::from_agents(vec![Agent {
        session: "chat".into(),
        agent_id: "agent".into(),
        conversation_id: "same".into(),
        ..Agent::default()
    }]);
    dir.reopen().save(A, "chat", &page("first")).unwrap();
    app.prefetch_chat("chat");
    drain(&app);
    app.pump();
    assert_eq!(app.take_prefetched("chat").unwrap().rows()[0].text, "first");

    // The reply is already queued before the Host changes at the same
    // address. Its agent and conversation ids may also be identical.
    app.prefetch_chat("chat");
    drain(&app);
    app.begin_feedback("chat", "request", 1, &mut json!({}));
    assert!(app.send_feedback("chat").is_some());
    identify(&mut app, "replacement");
    app.pump();
    assert!(!app.cache_readable("chat"));
    assert!(app.take_prefetched("chat").is_none());
    assert!(app.send_feedback("chat").is_none());
    app.prefetch_chat("chat");
    drain(&app);
    app.pump();
    assert!(app.take_prefetched("chat").is_none());
}
