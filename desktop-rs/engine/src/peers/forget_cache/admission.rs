use super::*;
use clarp_core::hosts;
use clarp_core::json::Object;

const C: &str = "https://c.invalid";
const BETA: &str = "clarp-server:beta";

fn roster(name: &str) -> Object {
    json!({"agents":[{"session":name, "last_message":name}]}).as_object().unwrap().clone()
}

fn add_peer(app: &mut Engine, url: &str, id: &str, token: &str) {
    hosts::remember(&mut app.settings, url, "Peer");
    hosts::set_identity(&mut app.settings, url, "", id);
    app.set_peer_credential(url, token);
    app.set_all_hosts(true);
}

fn enqueue(peer: &Engine, tag: String, object: Object) {
    peer.sender.send(Message::Reply(peer.api.reply_scope(), ApiReply::Json { tag, object: object.into() })).unwrap();
}

fn stream_connected(peer: &Engine) {
    peer.sender.send(Message::Sse(peer.api.media_generation(), peer.api.scope(), clarp_net::SseSignal::Connected(true))).unwrap();
}

#[test]
fn moved_peer_checks_the_credential_before_handing_back_a_selected_chat() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    let cache = dir.reopen();
    cache.save(ALPHA, "cold", &page("private")).unwrap();
    cache.save_roster(ALPHA, &roster("cold")).unwrap();
    add_peer(&mut app, B, "alpha", "first");
    app.select(&Session::new("@alpha/cold"));
    assert_eq!(app.conversation("@alpha/cold").unwrap().rows()[0].text, "private");

    app.repair_peer(B, C, "second", false);
    let candidate = app.peers.list[0].repair.as_mut().unwrap();
    identify(candidate, "alpha");
    stream_connected(candidate);
    app.pump();
    assert_eq!(app.peers.list[0].url, C);
    let peer = &mut app.peers.list[0].engine;
    assert_eq!(peer.selected_session(), "cold");
    assert!(peer.conversations["cold"].is_empty());
    peer.handle_failure("log-tail:cold", "refused", 403);
    assert!(peer.conversations["cold"].is_empty());
    assert!(!peer.cached_roster_readable() && !peer.cache_readable("cold"));
    assert!(!peer.search_messages("private", 10).cache_reading);
    assert_eq!(cache.load(ALPHA, "cold"), page("private"));
    assert_eq!(cache.load_roster(ALPHA), roster("cold"));
    dir.assert_empty(C);
}

#[test]
fn committed_peer_files_follow_the_same_token_across_moves_and_peer_rebuilds() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    let cache = dir.reopen();
    cache.save(ALPHA, "cold", &page("first")).unwrap();
    cache.save_roster(ALPHA, &roster("first")).unwrap();
    add_peer(&mut app, B, "alpha", "one");
    assert!(app.roster().find("@alpha/first").is_some());
    app.set_peer_credential(B, "two");
    assert!(app.roster().find("@alpha/first").is_none());
    assert!(app.peers.list[0].engine.roster.agents().is_empty());
    identify(&mut app.peers.list[0].engine, "alpha");
    app.pump();
    dispatch(&mut app.peers.list[0].engine, "second");
    drain(&app);

    app.select(&Session::new("@alpha/chat"));
    app.repair_peer(B, C, "two", false);
    let candidate = app.peers.list[0].repair.as_mut().unwrap();
    identify(candidate, "alpha");
    stream_connected(candidate);
    app.pump();
    assert_eq!(app.peers.list[0].url, C);
    assert_eq!(app.conversation("@alpha/chat").unwrap().rows()[0].text, "second");
    let peer = &app.peers.list[0].engine;
    assert!(peer.cached_roster_readable() && !peer.cache_readable("cold"));
    assert_eq!(peer.readable_cached_sessions(), (false, std::collections::HashSet::from(["chat".to_owned()])));
    let writer = peer.cache_save_token.clone().unwrap();
    app.set_all_hosts(false);
    assert!(writer.is_retired());
    app.set_all_hosts(true);
    assert!(app.roster().find("@alpha/second").is_some());
    app.set_peer_credential(C, "one");
    let peer = &mut app.peers.list[0].engine;
    assert!(peer.roster.agents().is_empty() && !peer.cache_readable("chat"));
    peer.open_log(&Session::new("cold"));
    assert_eq!(peer.conversations["cold"].rows()[0].text, "first");
}

#[test]
fn an_identified_repair_cannot_publish_until_the_primary_accepts_it() {
    for accept in [false, true] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        let cache = dir.reopen();
        cache.save_roster(ALPHA, &roster("kept")).unwrap();
        add_peer(&mut app, B, "alpha", "first");
        identify(&mut app.peers.list[0].engine, "alpha");
        app.pump();
        let retained = app.peers.list[0].engine.cache_save_token.clone().unwrap();
        app.repair_peer(B, C, "second", false);
        let candidate = app.peers.list[0].repair.as_mut().unwrap();
        identify(candidate, "alpha");
        candidate.apply_snapshot(&roster("candidate"));
        candidate.apply_log("chat", &page("candidate"), LoadKind::Tail);
        let writer = candidate.cache_save_token.clone().unwrap();
        app.pump();
        drain(&app);
        let candidate = app.peers.list[0].repair.as_mut().unwrap();
        assert!(!candidate.roster_saved && candidate.cache_save_due.is_empty());
        assert!(candidate.cache_writer().is_none());
        assert_eq!(cache.load_roster(ALPHA), roster("kept"));
        assert!(cache.load(ALPHA, "chat").is_empty());
        if accept {
            stream_connected(candidate);
            app.pump();
            assert!(retained.is_retired() && !writer.is_retired());
            let peer = &mut app.peers.list[0].engine;
            assert!(peer.cache_save_due.contains("chat"));
            peer.cache_save_due("chat", writer);
            drain(&app);
            assert_eq!(cache.load_roster(ALPHA), roster("candidate"));
            assert_eq!(cache.load(ALPHA, "chat")["turns"][0]["text"], "candidate");
        } else {
            app.cancel_peer_repair(B);
            assert!(writer.is_retired() && !retained.is_retired());
            assert!(app.peers.list[0].engine.cached_roster_readable());
            assert_eq!(cache.load_roster(ALPHA), roster("kept"));
        }
        dir.assert_empty(C);
    }
}

#[test]
fn only_the_surviving_address_can_publish_during_duplicate_resolution() {
    for alias_first in [false, true] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        let cache = dir.reopen();
        cache.save_roster(ALPHA, &roster("kept")).unwrap();
        add_peer(&mut app, B, "alpha", "saved");
        identify(&mut app.peers.list[0].engine, "alpha");
        app.pump();
        add_peer(&mut app, C, "", "alias");
        let alias = &mut app.peers.list[1].engine;
        alias.apply_snapshot(&roster("alias"));
        identify(alias, "alpha");
        let alias_writer = alias.cache_save_token.clone().unwrap();
        drain(&app);
        assert_eq!(cache.load_roster(ALPHA), roster("kept"));
        let saved = &app.peers.list[0].engine;
        let saved_writer = saved.cache_save_token.clone().unwrap();
        if alias_first {
            // The earlier peer now claims this id. Even a snapshot queued
            // on the previous owner in the same pump must stay unpublished.
            enqueue(saved, format!("snapshot:{}", saved.snapshot_generation), roster("late"));
            app.peers.list.swap(0, 1);
        }
        app.pump();
        drain(&app);
        assert_eq!(app.peers.list.len(), 1);
        assert_eq!(app.peers.list[0].url, if alias_first { C } else { B });
        assert_eq!(alias_writer.is_retired(), !alias_first);
        assert_eq!(saved_writer.is_retired(), alias_first);
        assert_eq!(cache.load_roster(ALPHA), roster(if alias_first { "alias" } else { "kept" }));
        dir.assert_empty(C);
    }
}

#[test]
fn a_live_repair_colliding_with_another_peer_never_overwrites_its_roster() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    let cache = dir.reopen();
    cache.save_roster(BETA, &roster("retained")).unwrap();
    add_peer(&mut app, B, "beta", "retained");
    add_peer(&mut app, C, "alpha", "moving");
    identify(&mut app.peers.list[0].engine, "beta");
    app.pump();
    let retained = app.peers.list[0].engine.cache_save_token.clone().unwrap();
    app.repair_peer(C, "https://moved.invalid", "replacement", false);
    let repair = app.peers.list[1].repair.as_mut().unwrap();
    let info = json!({"server_id":"beta","previous_server_ids":["alpha"]});
    let tag = format!("server-info:{}", repair.api.media_generation());
    repair.handle_json(&tag, info.as_object().unwrap());
    repair.apply_snapshot(&roster("discarded"));
    let writer = repair.cache_save_token.clone().unwrap();
    stream_connected(repair);
    app.pump();
    drain(&app);
    assert_eq!(app.peers.list.len(), 1);
    assert_eq!(app.peers.list[0].url, B);
    assert!(writer.is_retired() && !retained.is_retired());
    assert_eq!(cache.load_roster(BETA), roster("retained"));
    dir.assert_empty(ALPHA);
}

#[test]
fn forget_fences_first_binding_even_when_the_alias_only_knows_its_url() {
    for delivered in [false, true] {
        let dir = Scratch::new();
        let mut app = dir.engine(A);
        app.server_id = "alpha".into();
        add_peer(&mut app, B, "", "alias");
        add_peer(&mut app, C, "", "other");
        let alias = &mut app.peers.list[0].engine;
        let old = format!("snapshot:{}", alias.snapshot_generation);
        if delivered {
            alias.handle_json(&old, &roster("forgotten"));
        }
        app.peers.list[1].engine.apply_snapshot(&roster("other"));
        app.forget_credential();
        let alias = &app.peers.list[0].engine;
        enqueue(alias, format!("server-info:{}", alias.api.media_generation()), json!({"server_id":"alpha"}).as_object().unwrap().clone());
        if !delivered {
            enqueue(alias, old.clone(), roster("forgotten"));
        }
        identify(&mut app.peers.list[1].engine, "beta");
        app.pump();
        drain(&app);
        dir.assert_empty(ALPHA);
        dir.assert_empty(B);
        assert_eq!(dir.reopen().load_roster(BETA), roster("other"));
        let alias = &mut app.peers.list[0].engine;
        let fresh = format!("snapshot:{}", alias.snapshot_generation);
        assert!(alias.snapshot_in_flight && !alias.snapshot_applied && !alias.retiring_snapshot());
        assert_ne!(fresh, old);
        alias.handle_json(&fresh, &roster("current"));
        drain(&app);
        assert_eq!(dir.reopen().load_roster(ALPHA), roster("current"));
    }
}

#[test]
fn a_new_alias_after_forget_can_commit_fresh_data_but_cannot_read_leftovers() {
    let dir = Scratch::new();
    let mut app = dir.engine(A);
    app.server_id = "alpha".into();
    app.forget_credential();
    let cache = dir.reopen();
    // Simulate a failed unlink. The first post-Forget snapshot is eligible.
    cache.save(ALPHA, "cold", &page("leftover")).unwrap();
    cache.save_roster(ALPHA, &roster("leftover")).unwrap();
    add_peer(&mut app, B, "", "new");
    let release = hold_worker(&app);
    let alias = &mut app.peers.list[0].engine;
    alias.apply_snapshot(&roster("fresh"));
    identify(alias, "alpha");
    app.pump();
    let alias = &app.peers.list[0].engine;
    assert!(alias.roster_saved && !alias.cached_roster_readable());
    release.send(()).unwrap();
    drain(&app);
    assert_eq!(cache.load_roster(ALPHA), roster("fresh"));
    assert!(alias.cached_roster_readable() && !alias.cache_readable("cold"));
    let (original, exceptions) = alias.readable_cached_sessions();
    assert!(!original && exceptions.is_empty());
}

#[test]
fn unverified_rows_require_replacement_but_untouched_offline_chats_do_not() {
    for failure in ["missing_id", "refused", "interrupted", "retry"] {
        let dir = Scratch::new();
        let app = dir.engine(A);
        let cache = dir.reopen();
        cache.save(ALPHA, "clean", &page("offline")).unwrap();
        let mut peer = app.peer_engine(B, "same", "alpha");
        peer.reconnect();
        peer.open_log(&Session::new("clean"));
        peer.apply_log("chat", &page("before"), LoadKind::Tail);
        let tag = format!("server-info:{}", peer.api.media_generation());
        match failure {
            "missing_id" => identify(&mut peer, ""),
            "refused" => peer.handle_failure(&tag, "denied", 403),
            "retry" => peer.handle_failure(&tag, "temporary", 502),
            _ => {}
        }
        peer.apply_log("after", &page("after"), LoadKind::Tail);
        peer.apply_snapshot(&roster("unverified"));
        if failure != "retry" {
            peer.reconnect();
        }
        admit(&mut peer, "alpha");
        assert!(!peer.snapshot_applied && !peer.roster_saved);
        assert!(peer.conversations["chat"].needs_fresh_log());
        assert!(peer.conversations["after"].needs_fresh_log());
        assert!(!peer.conversations["clean"].needs_fresh_log());
        assert_eq!(peer.conversations["clean"].rows()[0].text, "offline");
        peer.apply_log("chat", &page("delta"), LoadKind::Delta);
        assert!(peer.conversations["chat"].needs_fresh_log() && !peer.cache_save_due.contains("chat"));
        peer.apply_log("chat", &page("current"), LoadKind::Replace);
        let writer = peer.cache_save_token.clone().unwrap();
        peer.cache_save_due("chat", writer);
        drain(&peer);
        assert!(cache.load_roster(ALPHA).is_empty());
        let saved = cache.load(ALPHA, "chat");
        assert_eq!(saved["turns"].as_array().unwrap().len(), 1);
        assert_eq!(saved["turns"][0]["text"], "current");
    }
}
