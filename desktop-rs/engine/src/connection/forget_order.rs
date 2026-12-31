//! Connection tests drive the pump with fake outcomes. The current-thread
//! runtime is never driven with network or storage work on it. Only the
//! ordering test runs a runtime, with entirely synthetic jobs.

use std::sync::{Arc, Mutex};

use clarp_core::chat_key::Session;
use clarp_core::settings::Settings;
use clarp_net::ApiReply;
use serde_json::json;

use crate::{Change, Config, Engine, EngineRuntime, Message};

const A: &str = "https://a.invalid";
const B: &str = "https://b.invalid";
const ALIAS: &str = "  https://a.invalid///  ";

fn runtime() -> Arc<EngineRuntime> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    Arc::new(EngineRuntime { runtime, credential_tasks: Default::default() })
}

fn engine(runtime: Arc<EngineRuntime>, base: &str) -> Engine {
    let config = Config {
        base_url: base.into(),
        token: "old".into(),
        settings: Settings::in_memory(),
        workspace_store: None,
        keyring: true,
        transcript_cache: None,
        form_events: None,
    };
    let mut app = Engine::build(config, runtime, Arc::new(|| {}));
    app.api.set_endpoint(app.base_url.parse().unwrap(), &app.token);
    app.has_stored_credential = true;
    app
}

/// The runtime stays parked. Tests deliver only the outcomes they choose.
pub(crate) fn idle_engine(base: &str) -> Engine {
    engine(runtime(), base)
}

fn task(app: &Engine, base: &str) -> tokio::task::Id {
    app.runtime.credential_tasks.lock().unwrap()[base].id()
}

fn removed(generation: u64, result: Result<(), String>) -> Message {
    Message::CredentialRemoved { base: A.into(), generation, result }
}

fn stored(generation: u64, result: Result<(), String>) -> Message {
    Message::CredentialStored { base: A.into(), generation, result }
}

fn log_tail(session: &str, host: &str) -> ApiReply {
    let body = json!({
        "conversation_id": host,
        "latest_revision": 7,
        "turns": [{"id": host, "role": "assistant", "text": host}]
    });
    ApiReply::Json { tag: format!("log-tail:{session}"), object: Arc::new(body.as_object().unwrap().clone()) }
}

#[test]
fn queued_log_replies_cannot_settle_another_hosts_load_or_save_its_transcript() {
    for old in [
        log_tail("x", "alpha"),
        ApiReply::Failed { tag: "log-tail:x".into(), message: "denied".into(), status: 403 },
        ApiReply::Failed { tag: "log-tail:x".into(), message: "gateway".into(), status: 502 },
    ] {
        let mut app = engine(runtime(), A);
        let root = std::env::temp_dir().join(format!("clarp-queued-log-{}", uuid::Uuid::new_v4()));
        let disk = clarp_core::transcript_cache::TranscriptCache::new(&root);
        app.transcript_cache = Some(disk.clone());
        app.request_tail("x", false);
        let scope = app.api.reply_scope();
        app.sender.send(Message::Reply(scope.clone(), old)).unwrap();
        app.sender.send(Message::Reply(scope, log_tail("only-on-a", "alpha"))).unwrap();

        app.connect_to_server(B, "beta-token");
        let saved = json!({
            "conversation_id":"beta", "latest_revision":3,
            "turns":[{"id":"b1","role":"assistant","text":"beta"}]
        });
        disk.save(B, "x", saved.as_object().unwrap()).unwrap();
        app.ensure_conversation("x");
        assert_eq!(app.with_conversation("x", |c| c.restore_cache_snapshot(&disk.load(B, "x"))), Some(true));
        app.request_tail("x", false);
        app.request_delta("x");
        let pending = app.outage.log_sent["x"];
        app.set_error("B notice");
        app.changes.clear();

        let changes = app.pump();
        let chat = &app.conversations["x"];
        assert_eq!(chat.rows().len(), 1);
        assert_eq!(chat.rows()[0].id, "b1");
        assert_eq!(chat.latest_revision(), 3);
        assert!(chat.loading() && chat.error().is_empty());
        assert!(!app.conversations.contains_key("only-on-a"));
        assert!(app.log_in_flight.contains("x"));
        assert_eq!(app.pending_log_mode["x"], "delta");
        assert_eq!(app.outage.log_sent["x"], pending);
        assert!(!app.outage_active() && app.outage.log_retry.is_empty());
        assert_eq!(app.error(), "B notice");
        assert!(!changes.iter().any(|c| matches!(c, Change::Conversation(_) | Change::Error)));
        assert!(app.cache_save_due.is_empty() && app.cache_saved_version.is_empty());
        assert_eq!(&disk.load(B, "x"), saved.as_object().unwrap());
        assert!(disk.load(B, "only-on-a").is_empty());

        // B's answer still belongs to x even after selection moves on.
        app.selected = Session::new("another");
        app.sender.send(Message::Reply(app.api.reply_scope(), log_tail("x", "beta"))).unwrap();
        app.pump();
        assert_eq!(app.conversations["x"].latest_revision(), 7);
        assert!(!app.conversations["x"].loading());
        assert_eq!(app.cache_save_due.len(), 1);
        assert!(!app.pending_log_mode.contains_key("x"));
        assert_ne!(app.outage.log_sent["x"], pending, "the queued delta started");
        app.sender.send(Message::Reply(app.api.reply_scope(), ApiReply::Failed {
            tag: "log-delta:x".into(), message: "B refused".into(), status: 403,
        })).unwrap();
        app.pump();
        assert!(!app.log_in_flight.contains("x"));
        assert!(app.conversations["x"].error().contains("B refused"));
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn queued_replies_require_the_issuing_client_before_observers_and_not_modified() {
    let rt = runtime();
    let other = engine(rt.clone(), A);
    let mut app = engine(rt, B);
    assert_eq!(other.api.media_generation(), app.api.media_generation());
    app.snapshot_in_flight = true;
    app.snapshot_applied = true;
    let snapshot = ApiReply::NotModified { tag: format!("snapshot:{}", app.snapshot_generation) };
    let catalog = ApiReply::Json { tag: "model-catalog".into(), object: Arc::default() };
    for reply in [catalog.clone(), snapshot.clone(), log_tail("x", "alpha")] {
        app.sender.send(Message::Reply(other.api.reply_scope(), reply)).unwrap();
    }
    let changes = app.pump();
    assert!(app.model_catalog_pending() && !changes.contains(&Change::Launch));
    assert!(app.snapshot_in_flight && app.snapshot_not_modified_count() == 0);
    assert!(!app.conversations.contains_key("x"));

    for reply in [catalog, snapshot] {
        app.sender.send(Message::Reply(app.api.clone().reply_scope(), reply)).unwrap();
    }
    app.pump();
    assert!(app.model_catalog_loaded());
    assert!(!app.snapshot_in_flight && app.snapshot_not_modified_count() == 1);
}

#[test]
fn queued_replies_recheck_after_a_reconnect_in_the_same_pump() {
    let mut app = engine(runtime(), A);
    app.connect_to_server(A, "");
    let generation = app.api.media_generation();
    app.sender.send(Message::Credential { base: A.into(), token: "replacement".into(), generation }).unwrap();
    // The real sink queues this failure synchronously, behind the reconnect.
    assert!(app.api.resolve("/agent-model-options").is_none());
    app.api.get("model-catalog", "/agent-model-options", &[]);
    app.sender.send(Message::Reply(app.api.reply_scope(), log_tail("x", "alpha"))).unwrap();
    app.pump();
    assert_ne!(app.api.media_generation(), generation);
    assert!(app.model_catalog_pending() && app.error().is_empty());
    assert!(!app.conversations.contains_key("x"));
}

#[test]
fn endpoint_retirement_releases_unanswered_room_and_log_reads() {
    let mut app = idle_engine(A);
    app.load_agent_conversations();
    app.load_agent_conversations();
    app.schedule_agent_conversations();
    let old = app.rooms_refresh;
    assert!(app.rooms_in_flight && app.rooms_dirty);
    app.log_in_flight.insert("x".into());
    app.with_conversation("x", |c| c.set_loading(true));
    app.forget_credential();
    assert_ne!(app.rooms_refresh, old);
    assert!(!app.rooms_in_flight && !app.rooms_dirty);
    assert!(app.log_in_flight.is_empty() && app.pending_log_mode.is_empty());
    app.connect_to_server(B, "new");
    app.sender.send(Message::RoomsDue(old)).unwrap();
    app.pump();
    assert!(!app.rooms_dirty);
    app.load_agent_conversations();
    assert!(app.rooms_in_flight);
}

#[test]
fn blank_connect_cannot_race_forget_and_failure_offers_retry() {
    let mut app = engine(runtime(), A);
    app.artifact_summary_server_info(json!({"server_id":"alpha"}).as_object().unwrap());
    assert!(app.verified_artifact_scope().is_some());
    app.cache_save_due.insert("chat".into());
    app.snapshot_applied = true;
    // An old read is already in the inbox. Forget retires it immediately.
    let old = app.api.media_generation();
    app.sender.send(Message::Credential { base: A.into(), token: "old".into(), generation: old }).unwrap();
    app.forget_credential();
    let first = app.api.media_generation();
    let deletion = task(&app, A);
    assert_ne!(first, old);
    assert!(app.endpoint().is_none() && app.api.resolve("/server-info").is_none());
    assert!(app.verified_artifact_scope().is_none() && app.cache_save_due.is_empty());
    assert!(!app.snapshot_applied && !app.has_stored_credential());

    // Empty Connect, managed Connect and an automatic retry arrive before
    // CredentialRemoved. None may schedule a lookup, even at the new generation.
    app.connect_to_server(ALIAS, "  ");
    app.connect_managed_host(ALIAS, "", "A", "Org");
    app.reconnect();
    assert_eq!(task(&app, A), deletion);
    assert!(app.saved_hosts().is_empty());
    app.sender.send(Message::Credential { base: A.into(), token: "old".into(), generation: first }).unwrap();
    app.pump();
    assert_eq!(app.api.media_generation(), first);
    assert!(app.endpoint().is_none());
    app.sender.send(removed(first, Err("remove failed".into()))).unwrap();
    let changes = app.pump();
    assert!(changes.contains(&Change::Connection) && changes.contains(&Change::Error));
    assert_eq!(app.error(), "remove failed");
    assert!(app.has_stored_credential() && !app.connecting());
    assert!(!app.has_stored_credential, "retry must not activate outage probes");
    app.reconnect();
    assert_eq!(app.connection_state(), "offline");
    assert!(app.endpoint().is_none());

    // Retry, obsolete first result, second success. No held Connect replays.
    app.forget_credential();
    let second = app.api.media_generation();
    assert_ne!(task(&app, A), deletion);
    app.sender.send(removed(first, Ok(()))).unwrap();
    app.pump();
    assert!(app.removal_pending(A));
    assert!(app.error().is_empty() && !app.has_stored_credential());
    app.sender.send(removed(second, Ok(()))).unwrap();
    app.pump();
    assert!(!app.removal_pending(A) && !app.has_stored_credential());
    assert!(app.endpoint().is_none() && app.api.resolve("/server-info").is_none());
    let prior = task(&app, A);
    app.connect_to_server(ALIAS, "");
    assert_ne!(task(&app, A), prior, "a new click after completion may look up the key");
}

#[test]
fn explicit_pairing_owns_the_route_before_old_writes_report() {
    for (save, delete) in [(Ok(()), Err("old removal".into())), (Err("old save".into()), Ok(()))] {
        let mut app = engine(runtime(), A);
        let old = app.api.media_generation();
        app.store_credential("old".into());
        app.forget_credential();
        let removal = app.api.media_generation();
        let deletion = task(&app, A);
        // A rejected work invite must leave the pending removal intact.
        app.pair_device(ALIAS, "pod://org-join?code=private");
        assert!(!app.error().is_empty() && !app.error().contains("private"));
        assert!(app.removal_pending(A));
        assert_eq!(app.api.media_generation(), removal);
        // Valid exchange arrives before the old store and remove callbacks.
        app.pair_device(ALIAS, "123456");
        let pairing = app.api.media_generation();
        app.reconnect();
        assert_eq!(app.connection_state(), "pairing");
        app.sender.send(Message::Reply(app.api.reply_scope(), ApiReply::Json {
            tag: format!("pairing:{pairing}"),
            object: Arc::new(json!({"device":{"token":"replacement"}}).as_object().unwrap().clone()),
        })).unwrap();
        app.pump();
        let current = app.api.media_generation();
        assert_ne!(current, pairing);
        assert_ne!(task(&app, A), deletion);
        app.connect_to_server(A, "");
        app.set_error("current notice");
        app.sender.send(stored(old, save)).unwrap();
        app.sender.send(removed(removal, delete)).unwrap();
        app.pump();
        assert!(!app.has_stored_credential() && !app.removal_pending(A));
        assert_eq!(app.error(), "current notice");
        assert_eq!(app.connection_state(), "connecting");
        assert_eq!(app.api.media_generation(), current);
        assert_eq!(app.token, "replacement");
        app.sender.send(stored(current, Ok(()))).unwrap();
        app.pump();
        assert!(app.has_stored_credential());
    }
}

#[test]
fn switching_hosts_blocks_only_the_pending_address_and_its_stale_peer_lookup() {
    let mut app = engine(runtime(), A);
    clarp_core::hosts::remember(&mut app.settings, A, "Alpha");
    app.set_all_hosts(true);
    app.set_peer_credential(A, "old");
    let old = app.api.media_generation();
    app.forget_credential();
    let removal = app.api.media_generation();
    // A is now a possible peer. B's own lookup proceeds, a blank switch
    // back to A must not even retire B. A's error and peer read arrive last.
    app.connect_to_server(B, "");
    let lookup = app.api.media_generation();
    assert_ne!(task(&app, B), task(&app, A));
    assert!(app.peer_hosts().is_empty());
    app.connect_to_server(ALIAS, "");
    app.sender.send(Message::Credential { base: B.into(), token: "beta".into(), generation: lookup }).unwrap();
    app.pump();
    assert_eq!(app.base_url(), B);
    assert_eq!(app.token, "beta");
    let current = app.api.media_generation();
    app.set_error("B notice");
    app.sender.send(stored(old, Err("A save".into()))).unwrap();
    app.sender.send(removed(removal, Err("A removal".into()))).unwrap();
    app.sender.send(Message::PeerCredential { base: A.into(), token: "old".into(), generation: 0 }).unwrap();
    app.pump();
    assert_eq!(app.api.media_generation(), current);
    assert!(app.has_stored_credential() && !app.removal_pending(A));
    assert_eq!(app.error(), "B notice");
    assert!(app.peer_hosts().is_empty());

    // A fresh managed save may repopulate A. A delayed peer read cannot
    // overwrite it when B becomes primary again.
    app.connect_managed_host(ALIAS, "replacement", "Alpha", "Org");
    app.sender.send(stored(app.api.media_generation(), Ok(()))).unwrap();
    app.sender.send(Message::PeerCredential { base: A.into(), token: "old".into(), generation: 0 }).unwrap();
    app.pump();
    app.connect_to_server(B, "beta");
    assert_eq!(app.peers.list.len(), 1);
    assert_eq!(app.peers.list[0].engine.token, "replacement");
}

#[test]
fn storage_orders_old_save_removal_replacement_and_lookup_per_address() {
    let rt = runtime();
    let mut peer = engine(rt.clone(), ALIAS);
    let mut primary = engine(rt.clone(), A);
    let mut other = engine(rt.clone(), B);
    // B must run to release A's older save, even after its peer is dropped.
    // The primary's remove, save and lookup must all wait for that save.
    let log = Arc::new(Mutex::new(Vec::new()));
    let (release, hold) = tokio::sync::oneshot::channel();
    let record = log.clone();
    peer.queue_credential(async move {
        hold.await.unwrap();
        record.lock().unwrap().push("old");
        stored(1, Ok(()))
    });
    drop(peer);
    let record = log.clone();
    primary.queue_credential(async move {
        record.lock().unwrap().push("removed");
        removed(2, Ok(()))
    });
    let record = log.clone();
    primary.queue_credential(async move {
        record.lock().unwrap().push("replacement");
        stored(3, Ok(()))
    });
    let record = log.clone();
    primary.queue_credential(async move {
        let token = record.lock().unwrap().last().unwrap().to_string();
        Message::Credential { base: A.into(), token, generation: 4 }
    });
    let record = log.clone();
    other.queue_credential(async move {
        record.lock().unwrap().push("B");
        release.send(()).unwrap();
        Message::Credential { base: B.into(), token: "beta".into(), generation: 1 }
    });
    // B can also be looking up A as a peer. Only A's tail should move.
    let (a, b) = (task(&primary, A), task(&other, B));
    let record = log.clone();
    other.queue_credential_for(ALIAS, async move {
        let token = record.lock().unwrap().last().unwrap().to_string();
        Message::PeerCredential { base: A.into(), token, generation: 5 }
    });
    assert_ne!(task(&primary, A), a);
    assert_eq!(task(&other, B), b);
    let last = rt.credential_tasks.lock().unwrap().remove(A).unwrap();
    rt.block_on(async {
        // Only a deadlock guard. The oneshot determines the execution order.
        tokio::time::timeout(std::time::Duration::from_secs(5), last).await.unwrap().unwrap();
    });
    assert_eq!(*log.lock().unwrap(), ["B", "old", "removed", "replacement"]);
    let replies: Vec<_> = primary.receiver.try_iter().collect();
    assert!(matches!(replies.as_slice(), [
        Message::CredentialRemoved { generation: 2, .. },
        Message::CredentialStored { generation: 3, .. },
        Message::Credential { token, .. }
    ] if token == "replacement"));
    let replies: Vec<_> = other.receiver.try_iter().collect();
    assert!(matches!(replies.as_slice(), [
        Message::Credential { base, .. },
        Message::PeerCredential { token, .. }
    ] if base == B && token == "replacement"));
}
