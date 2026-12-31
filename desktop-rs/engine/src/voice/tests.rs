//! The runtime stays parked. Deliver chosen replies and inspect the real
//! per-Host send slots, including which client IDs reach dispatch.
use super::*;
use crate::connection::forget_order::idle_engine;
use clarp_core::chat_key::Session;
use clarp_core::hosts;
use serde_json::json;

const BASE: &str = "https://primary.invalid";
const PEER: &str = "https://peer.invalid";
const CHAT: &str = "@peer/x";

fn identify(engine: &mut Engine, id: &str) {
    let tag = format!("server-info:{}", engine.api.media_generation());
    engine.handle_json(&tag, json!({"server_id":id}).as_object().unwrap());
}

fn snapshot(engine: &mut Engine, rows: Value) {
    let tag = format!("snapshot:{}", engine.snapshot_generation);
    engine.handle_json(&tag, json!({"agents":rows}).as_object().unwrap());
}

fn primary() -> Engine {
    let mut engine = idle_engine(BASE);
    engine.keyring = false;
    engine.waiting_for_session_choice = true;
    identify(&mut engine, "primary");
    snapshot(&mut engine, json!([{"session":"x","agent_id":"A"}]));
    engine
}

fn with_peer() -> Engine {
    let mut app = primary();
    hosts::remember(&mut app.settings, PEER, "Peer");
    hosts::set_identity(&mut app.settings, PEER, "", "peer");
    app.set_peer_credential(PEER, "fixture");
    app.set_all_hosts(true);
    let peer = &mut app.peers.list[0].engine;
    identify(peer, "peer");
    snapshot(peer, json!([{"session":"x","agent_id":"P"}]));
    app.rebuild_merged();
    app
}

fn confirm(engine: &mut Engine, session: &str) {
    let id = engine.send_in_flight[session].clone();
    let token = engine.deliveries[&id].1;
    engine.handle_json(&format!("send:{token}:{id}"), &Object::new());
}

#[test]
fn peer_reinstalls_before_first_live_share_a_client_but_need_their_own_roster() {
    let mut app = with_peer();
    let first = app.transcript_image_pairing(CHAT).unwrap();
    let scope = app.artifact_host_scope(CHAT).unwrap();
    assert_eq!(app.dictation_agent(CHAT), Some(DictationAgent::Id("P".into())));
    // No pump between reinstall and re-identification.
    let peer = &mut app.peers.list[0].engine;
    peer.snapshot_last = None;
    peer.reconnect();
    identify(peer, "peer");
    assert_eq!(peer.live_epoch, 0);
    let next = app.transcript_image_pairing(CHAT).unwrap();
    assert!(first != next && first.same_client(&next));
    assert_eq!(app.artifact_host_scope(CHAT).as_ref(), Some(&scope));
    assert_eq!(app.dictation_agent(CHAT), Some(DictationAgent::Pending));
    app.send_dictation("held", "", "", false, &Session::new(CHAT));
    assert!(app.peers.list[0].engine.send_in_flight.is_empty());
    assert_eq!(app.dictation_agent("x"), Some(DictationAgent::Id("A".into())));
    // A revalidated snapshot can resume even when the retained row is identical.
    let peer = &mut app.peers.list[0].engine;
    peer.changes.clear();
    let tag = format!("snapshot:{}", peer.snapshot_generation);
    peer.handle_not_modified(&tag);
    assert!(peer.changes.contains(&Change::Roster));
    assert_eq!(app.dictation_agent(CHAT), Some(DictationAgent::Id("P".into())));
    // Even two interrupted retries can be coalesced into one UI turn.
    let peer = &mut app.peers.list[0].engine;
    for _ in 0..2 {
        peer.snapshot_last = None;
        peer.reconnect();
        identify(peer, "peer");
    }
    snapshot(peer, json!([{"session":"x","agent_id":"P"}]));
    assert!(first.same_client(&app.transcript_image_pairing(CHAT).unwrap()));
    assert_eq!(app.artifact_host_scope(CHAT).as_ref(), Some(&scope));
    app.send_to(&Session::new(CHAT), "first", false);
    app.send_dictation("resumed", "", "", false, &Session::new(CHAT));
    let peer = &mut app.peers.list[0].engine;
    let resumed = peer.pending_sends["x"][0].client_id.clone();
    confirm(peer, "x");
    assert_eq!(peer.send_in_flight["x"], resumed);
    confirm(peer, "x");
    app.set_all_hosts(false);
    app.set_all_hosts(true);
    let rebuilt = app.transcript_image_pairing(CHAT).unwrap();
    assert!(!first.same_client(&rebuilt));
}

#[test]
fn reidentification_waits_for_the_current_snapshot_and_missing_is_terminal() {
    let mut app = primary();
    let old = app.snapshot_generation;
    app.snapshot_last = None;
    app.reconnect();
    identify(&mut app, "primary");
    app.handle_not_modified(&format!("snapshot:{old}"));
    assert_eq!(app.dictation_agent("x"), Some(DictationAgent::Pending));
    app.send_dictation("stale", "trace", "tx", false, &Session::new("x"));
    assert!(!app.sending());
    snapshot(&mut app, json!([{"session":"x","agent_id":"B"}]));
    assert_eq!(app.dictation_agent("x"), Some(DictationAgent::Id("B".into())));
    snapshot(&mut app, json!([{"session":"x","agent_id":"B","archived_at":1}]));
    assert!(app.archived().find("x").is_some());
    assert_eq!(app.dictation_agent("x"), None);
    app.send_dictation("gone", "", "", false, &Session::new("x"));
    assert!(app.send_owners.is_empty());
}

#[test]
fn a_waiting_peer_dictation_checks_the_issuing_row_before_the_next_merge() {
    let mut app = with_peer();
    app.send_to(&Session::new(CHAT), "first", false);
    app.send_dictation("private", "trace", "tx", true, &Session::new(CHAT));
    app.send_to(&Session::new(CHAT), "next", true);
    app.send_dictation("independent", "", "", false, &Session::new("x"));
    let primary_send = app.send_in_flight["x"].clone();
    let peer = &mut app.peers.list[0].engine;
    let queue = &peer.pending_sends["x"];
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0].body["session"], "x");
    assert_eq!(queue[0].body["trace_id"], "trace");
    assert_eq!(queue[0].body["transcription_id"], "tx");
    assert_eq!(queue[0].body["hands_free"], true);
    let skipped = queue[0].client_id.clone();
    let typed = queue[1].client_id.clone();
    snapshot(peer, json!([{"session":"x","agent_id":"Q"}]));
    assert_eq!(app.roster().find(CHAT).unwrap().agent_id, "@peer/P");
    assert_eq!(app.dictation_agent(CHAT), None);
    let peer = &mut app.peers.list[0].engine;
    confirm(peer, "x");
    assert_eq!(peer.send_in_flight["x"], typed);
    assert!(!peer.send_owners.contains_key(&skipped) && !peer.deliveries.contains_key(&skipped));
    assert!(peer.conversations["x"].rows().iter().any(|r| r.text == "private" && r.delivery_failed && !r.pending));
    confirm(peer, "x");
    assert!(!peer.sending() && peer.pending_sends.is_empty());
    assert_eq!(app.send_in_flight["x"], primary_send);
    confirm(&mut app, "x");
    assert!(!app.sending());
}

#[test]
fn legacy_names_require_a_present_row_and_survive_an_unchanged_wait() {
    let mut app = primary();
    snapshot(&mut app, json!([{"session":"x","persona":"Ada"},{"session":"y"}]));
    assert_eq!(app.dictation_agent("x"), Some(DictationAgent::LegacyName("Ada".into())));
    assert_eq!(app.dictation_agent("y"), Some(DictationAgent::LegacyName("y".into())));
    assert_eq!(app.dictation_agent("absent"), None);
    app.send_to(&Session::new("x"), "first", false);
    app.send_dictation("second", "", "", false, &Session::new("x"));
    let second = app.pending_sends["x"][0].client_id.clone();
    confirm(&mut app, "x");
    assert_eq!(app.send_in_flight["x"], second);
    app.send_dictation("third", "", "", false, &Session::new("x"));
    app.send_dictation("fourth", "", "", false, &Session::new("x"));
    snapshot(&mut app, json!([{"session":"x","persona":"Bea"}]));
    confirm(&mut app, "x");
    assert!(app.pending_sends.is_empty() && app.send_owners.is_empty() && !app.sending());
    assert_eq!(app.delivery_counter, 2);
    assert_eq!(app.conversations["x"].rows().iter().filter(|r| r.delivery_failed).count(), 2);
}

#[test]
fn a_timeout_cannot_release_a_waiting_dictation_after_removal_or_host_change() {
    for removed in [true, false] {
        let mut app = primary();
        app.send_to(&Session::new("x"), "first", false);
        app.send_dictation("private", "", "", false, &Session::new("x"));
        let first = app.send_in_flight["x"].clone();
        let token = app.deliveries[&first].1;
        if removed {
            snapshot(&mut app, json!([]));
        } else {
            // A different Host at the same address may issue the same agent ID.
            identify(&mut app, "other");
            snapshot(&mut app, json!([{"session":"x","agent_id":"A"}]));
        }
        app.delivery_timed_out("x", &first, token);
        assert_eq!(app.delivery_counter, 1);
        assert!(app.send_in_flight.is_empty() && app.pending_sends.is_empty() && !app.sending());
        assert!(app.conversations["x"].rows().iter().any(|r| r.text == "private" && r.delivery_failed));
    }
}
