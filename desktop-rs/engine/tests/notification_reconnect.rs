//! Stream-only recovery changes the contract without a manual reconnect.
mod common;

use clarp_engine::Change;
use common::{Driver, Host};
use serde_json::{Value, json};
use std::time::Duration;

fn question(id: &str) -> Value {
    json!({
        "type":"user-notification","event":"needs_you","alert":true,"unread":false,
        "session":"mike","agent_id":"a2","notification_id":format!("decision-{id}"),
        "decision_id":id,"response_type":"approval","revision":3,"preview":"Continue?",
        "order_epoch":"start","event_seq":7,"event_at_ms":60
    })
}

fn popups(d: &mut Driver, host: &Host, events: &[Value]) -> Vec<String> {
    d.changes.clear();
    for event in events {
        host.control("/__control/event", event.clone());
    }
    host.control(
        "/__control/event",
        json!({"type":"user-notification","preview":"boundary",
        "session":"end","alert":true,"unread":false}),
    );
    d.until_within("after all alerts", Duration::from_secs(20), |_, changes| {
        changes
            .iter()
            .any(|c| matches!(c, Change::Notification(p) if p.body == "boundary"))
    });
    d.changes
        .iter()
        .filter_map(|c| match c {
            Change::Notification(p) if p.body != "boundary" => {
                Some(p.notification.decision_id.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_replayed_decision_and_a_previously_closed_card_stay_quiet_after_restart() {
    let host = Host::start_with("decision-replay", &["--chat-read-cursor"]);
    let cache = std::env::temp_dir().join(format!("clarp-questions-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        d.engine.select("rachel");
        let closed =
            json!({"type":"chat-read","session":"mike","agent_id":"a2","decision_id":"closed"});
        assert_eq!(popups(&mut d, &host, &[question("live"), closed]), ["live"]);
    }
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        assert_eq!(
            popups(
                &mut d,
                &host,
                &[question("closed"), question("live"), question("new")]
            ),
            ["new"]
        );
        assert!(!d.engine.roster().find("mike").unwrap().unread);
    }
    std::fs::remove_dir_all(&cache).unwrap();
}

#[test]
fn an_automatic_stream_reconnect_refreshes_the_notification_contract_before_focus() {
    let host = Host::start("notification-refresh");
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("legacy restoration", |_| {
        !host.requests("POST", "/select").is_empty()
    });
    let mutations = host.requests("POST", "/select").len();
    let info = host.requests("GET", "/server-info").len();
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    host.control("/__control/outage", json!({"seconds":0.05}));
    d.until("rechecking after the automatic drop", |e| {
        e.connected() && host.requests("GET", "/server-info").len() > info
    });
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{
            "chat_cursor":{"latest":8,"read_through":6},"chat_cursor_message_id":"hidden"
        }}),
    );
    d.engine.select("mike");
    d.until("selection log while handshake is held", |e| {
        e.conversation("mike").is_some_and(|c| !c.is_empty())
    });
    assert_eq!(host.requests("POST", "/select").len(), mutations);
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("one passive selection on the upgraded Host", |e| {
        e.roster().find("mike").is_some_and(|r| r.unread)
            && host.requests("POST", "/select").len() > mutations
    });
    let selected = host.requests("POST", "/select");
    assert_eq!(selected.len(), mutations + 1);
    assert_eq!(
        selected[mutations]["body"],
        json!({"session":"mike","read":false})
    );
    d.engine.read_visible_chat("mike");
    let probes = host.requests("GET", "/server-info").len();
    host.control("/__control/chat-read-feature", json!({"enabled":false}));
    host.control("/__control/outage", json!({"seconds":0.05}));
    d.until("event-only Host drops its cursor projection", |e| {
        e.connected()
            && host.requests("GET", "/server-info").len() > probes
            && e.roster().find("mike").is_some_and(|r| !r.unread)
    });
    d.engine.select("rachel");
    d.until("legacy select", |_| {
        host.requests("POST", "/select").len() == mutations + 2
    });
    assert_eq!(
        host.requests("POST", "/select").last().unwrap()["body"],
        json!({"session":"rachel"})
    );
    assert!(host.requests("POST", "/chat-read").is_empty());
}
