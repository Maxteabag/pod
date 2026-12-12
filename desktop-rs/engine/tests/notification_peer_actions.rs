//! A peer's popup arrives before the refreshed Updates index.
mod common;

use clarp_engine::Change;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

#[test]
fn a_peer_button_uses_its_original_host_agent_and_decision_revision() {
    // SAFETY: this test binary has one test. Configure the fake Host before its threads start.
    unsafe { std::env::set_var("CLARP_PEER_TOKEN", "probe-token") };
    let primary = Host::start_with("button-main", &["--chat-read-cursor"]);
    let peer = Host::start_with("button-peer", &["--peer", "--chat-read-cursor"]);
    peer.control(
        "/__control/add-agent",
        json!({"session":"mike","persona":"Mike"}),
    );
    let mut settings = clarp_core::settings::Settings::in_memory();
    clarp_core::hosts::remember(&mut settings, &peer.base, "Peer Host");
    settings.set(clarp_core::all_hosts::SETTING, true);
    let mut d = Driver::with_settings(&primary.base, settings);
    let remote = "@fake-host-2/mike";
    d.connect();
    d.until("both chats visible", |e| {
        e.roster().find("mike").is_some()
            && e.roster().find(remote).is_some()
            && e.live_epoch(&peer.base).is_some_and(|n| n >= 1)
    });
    peer.control(
        "/__control/event",
        json!({
            "type":"user-notification","event":"needs_you","alert":true,"unread":false,
            "session":"mike","agent_id":"mike-id","notification_id":"decision-peer",
            "decision_id":"peer","response_type":"approval","revision":3,"preview":"Continue?",
            "order_epoch":"start","event_seq":7,"event_at_ms":60
        }),
    );
    d.until_within("peer question",Duration::from_secs(20),|_, changes|{
        changes.iter().any(|c| matches!(c, Change::Notification(p) if p.session == remote && p.notification.decision_id == "peer"))
    });
    let target = ("fake-host-2", "mike-id");
    d.engine.mute_from_notification("mike", target.0, target.1);
    d.engine
        .mute_from_notification(remote, target.0, "previous");
    assert!(
        !d.engine
            .answer_popup("mike", target, "peer", Some(3), "approval", "accepted")
    );
    assert!(
        !d.engine
            .answer_popup(remote, target, "peer", Some(2), "approval", "accepted")
    );
    assert!(
        d.engine
            .answer_popup(remote, target, "peer", Some(3), "approval", "accepted")
    );
    d.engine.mute_from_notification(remote, target.0, target.1);
    let path = "/decisions/peer/resolve";
    d.until("correct route", |_| {
        !peer.requests("POST", path).is_empty() && !peer.requests("POST", "/agent-mute").is_empty()
    });
    for path in [path, "/agent-mute"] {
        assert!(primary.requests("POST", path).is_empty());
        assert_eq!(peer.requests("POST", path).len(), 1);
    }
    let body = &peer.requests("POST", path)[0]["body"];
    assert_eq!(body["expected_revision"], 3);
    assert_eq!(body["choice"], "accepted");
    assert_eq!(
        peer.requests("POST", "/agent-mute")[0]["body"],
        json!({"session":"mike","if_agent_id":"mike-id","muted":true})
    );
    for (id, owner, expected) in [("previous", "a2", false), ("current", "mike-id", true)] {
        peer.control(
            "/__control/attention",
            json!({"items":[{
                "id":id, "decision_id":id,"session":"mike","agent_id":owner,
                "kind":"decision","title":"Question","revision":1
            }]}),
        );
        d.until("updated peer attention", |e| {
            e.attention_items()
                .iter()
                .any(|i| i["session"] == remote && i["decision_id"] == id)
        });
        assert_eq!(
            d.engine.pending_attention_sessions().any(|s| s == remote),
            expected
        );
    }
}
