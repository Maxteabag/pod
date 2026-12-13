//! The runtime is parked. Seed a down panel without enumerating interfaces,
//! then use the normal probe dispatch, connection changes and replies.

use super::{Down, HostDownStatus, Watch};
use crate::connection::forget_order::idle_engine;
use crate::{Engine, Message};
use clarp_core::host_down::{Attempt, Reason};
use clarp_net::probe::Probe;

const A: &str = "https://a.invalid";

fn watch(app: &Engine) -> &Watch {
    app.host_down.watches.iter().find(|w| w.url == A).unwrap()
}

fn start_probe(app: &mut Engine) -> u64 {
    app.host_down.started = true;
    app.host_down.watches.push(Watch {
        url: A.into(),
        seen_live: true,
        last_ok_ms: Some(1),
        saved_at: None,
        down: Some(Down {
            since_ms: 2, attempts: 0, backoff_step: 0, last: None, reason: Reason::Unknown,
            next_at: None, in_flight: None, answered: false,
        }),
        back_until: None,
        generation: 0,
        host_version: String::new(),
        contract: None,
    });
    app.probe_host(A);
    assert!(watch(app).down.as_ref().unwrap().in_flight.is_some());
    watch(app).generation
}

fn answered() -> Probe {
    Probe::Answered { server_id: "alpha".into(), version: "1".into(), contract: Some(1) }
}

#[test]
fn queued_answer_and_retries_cannot_displace_the_same_address_lookup() {
    for (retry_due, behind_lookup) in [(false, false), (true, false), (true, true)] {
        let mut app = idle_engine(A);
        let generation = start_probe(&mut app);
        let outcome = if retry_due {
            app.host_probed(A, generation, Probe::Failed(Attempt::Refused));
            Message::HostProbeDue { url: A.into(), generation: watch(&app).generation }
        } else {
            Message::HostProbed { url: A.into(), generation, probe: answered() }
        };
        let deferred = if behind_lookup {
            Some(outcome)
        } else {
            app.sender.send(outcome).unwrap();
            None
        };
        app.connect_to_server(" https://a.invalid/// ", "");
        let lookup = app.api.media_generation();
        assert!(app.has_stored_credential() && app.runtime.credential_tasks.lock().unwrap().contains_key(A));
        app.pump();
        app.host_try_again(A);
        assert!(app.endpoint().is_none() && app.api.resolve("/server-info").is_none());
        assert_eq!(app.api.media_generation(), lookup);
        assert!(!app.snapshot_in_flight && !app.connecting());
        let down = watch(&app).down.as_ref().unwrap();
        assert!(down.in_flight.is_none() && down.next_at.is_none() && !down.answered);
        assert_eq!(down.attempts, u32::from(retry_due));
        assert!(watch(&app).host_version.is_empty());

        app.sender.send(Message::Credential { base: A.into(), token: "replacement".into(), generation: lookup }).unwrap();
        if let Some(outcome) = deferred {
            app.sender.send(outcome).unwrap();
        }
        app.pump();
        assert_eq!(app.api.media_generation(), lookup + 1);
        assert!(app.endpoint().is_some_and(|(_, t)| t == "replacement"));
        assert!(app.api.resolve("/server-info").is_some() && app.snapshot_in_flight);
        assert!(watch(&app).down.as_ref().unwrap().in_flight.is_none());
        assert!(app.connecting() && app.error().is_empty());
        app.set_connection_state("live");
        app.pump();
        assert_eq!(app.host_down(A).unwrap().status, HostDownStatus::BackOnline);
    }
}

#[test]
fn a_second_blank_connect_supersedes_the_first_and_a_miss_releases_the_panel() {
    let mut app = idle_engine(A);
    start_probe(&mut app);
    app.connect_to_server(A, "");
    let old = app.api.media_generation();
    app.connect_to_server(A, "");
    let current = app.api.media_generation();
    assert_ne!(old, current);
    app.sender.send(Message::Credential { base: A.into(), token: "old".into(), generation: old }).unwrap();
    app.pump();
    assert!(app.endpoint().is_none() && app.host_down(A).is_some());
    app.sender.send(Message::Credential { base: A.into(), token: String::new(), generation: current }).unwrap();
    app.pump();
    let tag = format!("server-info:{}", app.api.media_generation());
    app.handle_failure(&tag, "sign in", 401);
    app.pump();
    assert_eq!(app.connection_state(), "unauthorized");
    assert!(app.host_down(A).is_none() && !app.has_stored_credential());
}

#[test]
fn an_old_answer_cannot_reconnect_a_new_endpoint_on_the_same_engine() {
    let mut app = idle_engine(A);
    let old = start_probe(&mut app);
    app.connect_to_server(A, "replacement");
    let current = app.api.media_generation();
    app.set_connection_state("offline");
    app.set_error("current notice");
    app.host_probed(A, old, answered());
    assert_eq!(app.api.media_generation(), current);
    assert_eq!(app.error(), "current notice");
    assert!(watch(&app).down.as_ref().unwrap().in_flight.is_none());
    app.probe_host(A);
    let fresh = watch(&app).generation;
    app.host_probed(A, fresh, answered());
    assert_eq!(app.api.media_generation(), current + 1);
    assert!(app.endpoint().is_some_and(|(_, t)| t == "replacement"));
}

#[test]
fn a_probe_cannot_follow_a_peer_to_a_new_engine_at_the_same_generation() {
    let mut app = idle_engine("https://b.invalid");
    app.set_connection_state("live");
    clarp_core::hosts::remember(&mut app.settings, A, "Alpha");
    app.set_all_hosts(true);
    app.set_peer_credential(A, "old");
    let original = app.peers.list[0].engine.api.media_generation();
    let generation = start_probe(&mut app);
    app.set_peer_credential(A, "replacement");
    app.peers.list[0].engine.set_connection_state("offline");
    assert_eq!(app.peers.list[0].engine.api.media_generation(), original);
    app.host_probed(A, generation, answered());
    assert_eq!(app.peers.list[0].engine.api.media_generation(), original);
    assert!(watch(&app).host_version.is_empty());

    // A dropped and recreated watch must not let an old reply consume a
    // newer in-flight slot, even when both are the first probe of that URL.
    app.set_all_hosts(false);
    app.pump();
    assert!(app.host_down(A).is_none());
    app.set_all_hosts(true);
    app.peers.list[0].engine.set_connection_state("offline");
    let fresh = start_probe(&mut app);
    assert_ne!(fresh, generation);
    app.host_probed(A, generation, Probe::Failed(Attempt::Refused));
    assert!(watch(&app).down.as_ref().unwrap().in_flight.is_some());
    app.host_probed(A, fresh, answered());
    let current = &app.peers.list[0].engine;
    assert_eq!(current.api.media_generation(), original + 1);
    assert!(current.endpoint().is_some_and(|(_, t)| t == "replacement"));
    assert_eq!(app.connection_state(), "live");
}
