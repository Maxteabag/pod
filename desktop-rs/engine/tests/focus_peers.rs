//! Both simulated Hosts have a slow focus response. Changing Hosts releases
//! only unsent selections, independently of the visible transcripts.

mod common;

use clarp_core::chat_key::Session;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

const HOLD: &str = "/__control/hold-notification-response";

fn visits(host: &Host) -> Vec<String> {
    host.requests("APPLIED", "/select")
        .iter()
        .map(|row| row["body"]["session"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn switching_away_from_either_host_discards_its_pending_selection() {
    // SAFETY: this binary has one test. Set the fixture token before any
    // engine threads or Host subprocesses start.
    unsafe { std::env::set_var("CLARP_PEER_TOKEN", "probe-token") };
    let primary = Host::start_fixture("focus-primary", "focus_host.py", &[]);
    let peer = Host::start_fixture("focus-peer", "focus_host.py", &["--peer"]);
    for host in [&primary, &peer] {
        host.control(HOLD, json!({"path":"/select","once":true}));
    }
    let mut settings = clarp_core::settings::Settings::in_memory();
    clarp_core::hosts::remember(&mut settings, &peer.base, "Peer");
    settings.set(clarp_core::all_hosts::SETTING, true);
    let mut d = Driver::with_settings(&primary.base, settings);
    d.connect();
    d.until("primary held and peer ready", |e| {
        !primary.requests("HELD", "/select").is_empty()
            && e.roster().find("@fake-host-2/nova").is_some()
    });
    d.engine.select(&Session::new("mike"));
    d.engine.select(&Session::new("@fake-host-2/nova"));
    d.until("peer independent of the primary focus write", |e| {
        !peer.requests("HELD", "/select").is_empty()
            && e.conversation("@fake-host-2/nova")
                .is_some_and(|c| !c.is_empty())
    });
    d.engine.select(&Session::new("@fake-host-2/tia"));
    d.engine.select(&Session::new("rachel"));
    primary.control(HOLD, json!({}));
    d.until("back on the primary", |_| visits(&primary).len() >= 2);
    assert!(visits(&peer).is_empty());
    d.engine.select(&Session::new("@fake-host-2/nova"));
    peer.control(HOLD, json!({}));
    d.until("back on the peer", |_| visits(&peer).len() >= 2);
    d.settle(Duration::from_millis(100));
    let trace = (visits(&primary), visits(&peer));
    assert_eq!(trace.0, ["rachel", "rachel"], "{trace:?}");
    assert_eq!(trace.1, ["nova", "nova"], "{trace:?}");

    // The window can call shutdown while the engine remains allocated.
    peer.control(HOLD, json!({"path":"/select","once":true}));
    d.engine.select(&Session::new("@fake-host-2/nova"));
    d.until("another peer request held", |_| {
        peer.requests("HELD", "/select").len() == 2
    });
    d.engine.select(&Session::new("@fake-host-2/tia"));
    d.engine.shutdown();
    peer.control(HOLD, json!({}));
    d.until("last in-flight peer request applied", |_| {
        visits(&peer).len() >= 3
    });
    d.settle(Duration::from_millis(150));
    assert_eq!(visits(&peer), ["nova", "nova", "nova"]);
}
