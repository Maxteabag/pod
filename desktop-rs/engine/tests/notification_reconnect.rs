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

#[test]
fn a_failed_first_stream_waits_for_the_new_contract_and_records_an_early_popup() {
    let host = Host::start("first-stream-refresh");
    host.control(
        "/__control/fail",
        json!({"path":"/events","status":502,"count":1}),
    );
    host.control("/__control/hold-events", json!({"hold":true}));
    let cache = std::env::temp_dir().join(format!("clarp-early-alert-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    let event = json!({
        "type":"user-notification", "event":"reply", "alert":true, "unread":true,
        "session":"rachel", "agent_id":"a1", "notification_id":"reply-before-info",
        "preview":"Ready", "chat_cursor":{"latest":4,"read_through":3},
        "chat_cursor_message_id":"not-yet-visible", "order_epoch":"fresh", "event_seq":3, "event_at_ms":40
    });
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.engine.start();
        d.until("one refusal and one outstanding stream", |e| {
            !e.connected()
                && e.roster().find("mike").is_some()
                && host.requests("GET", "/events").len() >= 2
        });
        host.control(
            "/__control/chat-read-feature",
            json!({"enabled":true,"hold":true}),
        );
        host.control("/__control/agent",json!({"session":"rachel","set":{
            "chat_cursor":{"latest":4,"read_through":3},"chat_cursor_message_id":"not-yet-visible"
        }}));
        d.engine.select("mike");
        d.until("loaded log during the failed first stream", |e| {
            e.conversation("mike").is_some_and(|c| !c.is_empty())
        });
        assert!(
            !host
                .requests("POST", "/select")
                .iter()
                .any(|r| r["body"]["session"] == "mike")
        );
        host.control("/__control/hold-events", json!({"hold":false}));
        d.until("second connection checks the new Host contract", |e| {
            e.notification_check("mike", "fake-host-1").is_some()
        });
        let generation = d.engine.notification_check("mike", "fake-host-1").unwrap();
        assert!(
            !d.engine
                .notification_target_matches("mike", "fake-host-1", "a2")
        );
        assert_eq!(popups(&mut d, &host, std::slice::from_ref(&event)), [""]);
        host.control("/__control/chat-read-feature", json!({"enabled":true}));
        d.until("one passive focus and an unread reply", |e| {
            e.notification_check_finished("mike", generation)
                && e.roster().find("rachel").is_some_and(|r| r.unread)
                && host
                    .requests("POST", "/select")
                    .iter()
                    .any(|r| r["body"]["session"] == "mike")
        });
        let selected: Vec<_> = host
            .requests("POST", "/select")
            .into_iter()
            .filter(|r| r["body"]["session"] == "mike")
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0]["body"], json!({"session":"mike","read":false}));
    }
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        d.engine.select("mike");
        assert!(popups(&mut d, &host, &[event]).is_empty());
        assert!(d.engine.roster().find("rachel").unwrap().unread);
        assert!(host.requests("POST", "/chat-read").is_empty());
    }
    std::fs::remove_dir_all(cache).unwrap();
}

#[test]
fn a_live_query_replacement_can_cross_an_upgrade_without_a_disconnect() {
    let host = Host::start("replaced-stream-refresh");
    host.control("/__control/live", json!({"on":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("the initial selection was acknowledged", |e| {
        e.notification_target_matches("rachel", "fake-host-1", "a1")
            && !host.requests("POST", "/select").is_empty()
    });
    let streams = host.requests("GET", "/events").len();
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    d.engine.select("mike");
    d.until(
        "an uninterrupted replacement asks about the contract",
        |e| {
            e.notification_check("mike", "fake-host-1").is_some()
                && host.requests("GET", "/events").len() > streams
        },
    );
    assert!(
        !host
            .requests("POST", "/select")
            .iter()
            .any(|r| r["body"]["session"] == "mike")
    );
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("the replacement stream permits passive focus", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"]["session"] == "mike")
    });
    assert_eq!(
        host.requests("POST", "/select").last().unwrap()["body"],
        json!({"session":"mike","read":false})
    );
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn an_undone_question_accepts_a_new_choice_only_at_its_new_revision() {
    let host = Host::start_with("question-revision", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select("rachel");
    let target = ("fake-host-1", "a2");
    let id = "refresh-choice";
    let path = "/decisions/refresh-choice/resolve";
    let mut notice = question(id);
    notice["response_type"] = json!("single_choice");
    notice["options"] = json!([{"id":"left","label":"Left"},{"id":"right","label":"Right"}]);
    let item = json!({"id":id,"type":"decision","decision_id":id,"revision":3,"session":"mike",
                     "agent_name":"Mike","title":"Continue?","response_type":"single_choice"});
    host.control("/__control/attention", json!({"items":[item]}));
    d.until("initial pending approval", |e| {
        e.attention_items().iter().any(|i| i["decision_id"] == id)
    });
    assert_eq!(popups(&mut d, &host, &[notice]), [id]);
    assert!(
        d.engine
            .answer_popup("mike", target, id, Some(3), "single_choice", "left")
    );
    d.until_within(
        "held choice at revision four",
        Duration::from_secs(20),
        |_, changes| {
            changes.iter().any(|c| {
                matches!(c,Change::Notification(q) if q.notification.decision_id==id
            && q.notification.response_type=="answered" && q.notification.revision==Some(4))
            })
        },
    );
    d.changes.clear();
    assert!(
        !d.engine
            .answer_popup("mike", target, id, Some(3), "answered", "undo")
    );
    assert!(
        d.engine
            .answer_popup("mike", target, id, Some(4), "answered", "undo")
    );
    d.until_within(
        "redisplay the pending revision while the attention row is stale",
        Duration::from_secs(20),
        |_, changes| {
            changes.iter().any(|c| {
                matches!(c,Change::Notification(q) if q.notification.decision_id==id
            && q.notification.response_type=="single_choice" && q.notification.revision==Some(5))
            })
        },
    );
    assert!(
        !d.engine
            .answer_popup("mike", target, id, Some(3), "single_choice", "right")
    );
    assert!(
        d.engine
            .answer_popup("mike", target, id, Some(5), "single_choice", "right")
    );
    d.until("one second answer", |_| {
        host.requests("POST", path).len() >= 2
    });
    let answers = host.requests("POST", path);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[1]["body"]["expected_revision"], 5);
    assert_eq!(answers[1]["body"]["answer"]["option_id"], "right");
    assert_eq!(
        host.requests("POST", "/decisions/refresh-choice/undo")
            .len(),
        1
    );
}
