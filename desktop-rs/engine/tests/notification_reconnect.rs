//! Stream-only recovery changes the contract without a manual reconnect.
mod common;
#[path = "notification/turnover.rs"]
mod turnover;

use clarp_core::chat_key::Session;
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
        d.engine.select(&Session::new("rachel"));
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
    d.engine.select(&Session::new("mike"));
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
    d.engine.select(&Session::new("rachel"));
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
        d.engine.select(&Session::new("mike"));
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
        d.engine.select(&Session::new("mike"));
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
    d.engine.select(&Session::new("mike"));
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
    d.engine.select(&Session::new("rachel"));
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

#[test]
fn the_first_successful_stream_must_confirm_a_legacy_selection_is_still_safe() {
    let host = Host::start("first-stream-upgrade");
    host.control("/__control/hold-events", json!({"hold":true}));
    let mut d = Driver::new(&host.base);
    d.engine.start();
    d.until("legacy roster before first live stream", |e| {
        !e.connected()
            && e.roster().find("mike").is_some()
            && !host.requests("GET", "/events").is_empty()
    });
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    d.engine.select(&Session::new("mike"));
    d.until("cached chat loaded before the live handshake", |e| {
        e.conversation("mike").is_some_and(|c| !c.is_empty())
    });
    assert!(host.requests("POST", "/select").is_empty());
    host.control("/__control/hold-events", json!({"hold":false}));
    d.until(
        "successful first stream rechecks legacy capabilities",
        |e| e.notification_check("mike", "fake-host-1").is_some(),
    );
    assert!(host.requests("POST", "/select").is_empty());
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("first passive focus", |_| {
        !host.requests("POST", "/select").is_empty()
    });
    let selected = host.requests("POST", "/select");
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0]["body"], json!({"session":"mike","read":false}));
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn the_first_legacy_unread_survives_a_held_downgrade_handshake() {
    let host = Host::start_with("early-downgrade", &["--chat-read-cursor"]);
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{"chat_cursor":{"latest":2,"read_through":2}}}),
    );
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    assert!(!d.engine.roster().find("mike").unwrap().unread);
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":false,"hold":true}),
    );
    host.control("/__control/outage", json!({"seconds":0.05}));
    d.until("legacy handshake held", |e| {
        e.notification_check("mike", "fake-host-1").is_some()
    });
    let generation = d.engine.notification_check("mike", "fake-host-1").unwrap();
    let silent = json!({"type":"chat-unread","event":"reply","session":"mike","agent_id":"a2",
        "unread":true,"alert":false,"order_epoch":"legacy","event_at_ms":15,"event_seq":3});
    assert!(popups(&mut d, &host, &[silent]).is_empty());
    host.control("/__control/chat-read-feature", json!({"enabled":false}));
    d.until("the early event is the new unread authority", |e| {
        e.notification_check_finished("mike", generation)
            && e.roster().find("mike").is_some_and(|a| a.unread)
    });
    host.control(
        "/__control/agent",
        json!({"session":"rachel","set":{"muted":true}}),
    );
    d.until("changed roster as a barrier", |e| {
        e.roster().find("rachel").is_some_and(|a| a.muted)
    });
    assert!(d.engine.roster().find("mike").unwrap().unread);
    d.engine.select(&Session::new("mike"));
    d.until("legacy explicit read", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"] == json!({"session":"mike"}))
    });
    assert!(!d.engine.roster().find("mike").unwrap().unread);
}

#[test]
fn a_conflicting_first_alert_waits_for_a_fresh_roster_and_the_old_owner_stays_quiet() {
    let host = Host::start_with("held-owner", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    let before = host.requests("GET", "/agents/snapshot").len();
    host.control("/__control/hold-roster", json!({"hold":true}));
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{
            "agent_id":"new-owner","chat_cursor":{"latest":1,"read_through":0},
            "chat_cursor_message_id":"first-new"
        }}),
    );
    d.until("holding the new owner's roster", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    let reply = json!({"type":"user-notification","event":"reply","session":"mike","agent_id":"new-owner",
        "alert":true,"unread":true,"notification_id":"reply-new","preview":"New owner",
        "chat_cursor":{"latest":1,"read_through":0},"chat_cursor_message_id":"first-new"});
    let mut card = question("new-card");
    card["agent_id"] = json!("new-owner");
    assert!(popups(&mut d, &host, &[reply.clone(), card.clone(), reply, card]).is_empty());
    assert_eq!(d.engine.roster().find("mike").unwrap().agent_id, "a2");
    host.control("/__control/hold-roster", json!({"hold":false}));
    d.until_within(
        "both notifications after verified replacement",
        Duration::from_secs(20),
        |e, changes| {
            e.roster()
                .find("mike")
                .is_some_and(|a| a.agent_id == "new-owner" && a.unread)
                && changes
                    .iter()
                    .filter(|c| matches!(c,Change::Notification(p) if p.session=="mike"))
                    .count()
                    >= 2
        },
    );
    let ids: Vec<_> = d
        .changes
        .iter()
        .filter_map(|c| match c {
            Change::Notification(p) if p.session == "mike" => {
                Some(p.notification.notification_id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["reply-new", "decision-new-card"]);
    assert!(popups(&mut d, &host, &[question("late")]).is_empty());
    host.control(
        "/__control/agent",
        json!({"session":"rachel","set":{"muted":true}}),
    );
    d.until("fresh confirmation of original removal", |e| {
        e.roster().find("rachel").is_some_and(|a| a.muted)
    });
    assert!(
        !d.changes
            .iter()
            .any(|c| matches!(c,Change::Notification(p) if p.session=="mike"))
    );
    assert!(d.engine.roster().find("mike").unwrap().unread);
}

#[test]
fn a_read_that_beats_the_replacement_roster_survives_an_old_snapshot_and_restart() {
    let host = Host::start_with("replacement-receipt", &["--chat-read-cursor"]);
    let cache = std::env::temp_dir().join(format!("clarp-replacement-read-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    let old = json!({"type":"user-notification","event":"reply","session":"mike","agent_id":"a2",
                     "alert":true,"unread":true,"notification_id":"old","preview":"Old agent",
                     "order_epoch":"one","event_at_ms":7,"event_seq":1,
                     "chat_cursor":{"latest":1,"read_through":0},"source_message_id":"first"});
    let read = json!({"type":"chat-read","session":"mike","agent_id":"new",
                      "order_epoch":"one","read_through_ms":7,"read_through_seq":3,
                      "chat_cursor":{"latest":1,"read_through":1}});
    let mut replay = old.clone();
    replay["agent_id"] = json!("new");
    replay["event_seq"] = json!(3);
    replay["notification_id"] = json!("new-first");
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        d.engine.select(&Session::new("rachel"));
        assert_eq!(popups(&mut d, &host, &[old]).len(), 1);
        let before = host.requests("GET", "/agents/snapshot").len();
        host.control("/__control/hold-roster", json!({"hold":true}));
        host.control(
            "/__control/agent",
            json!({"session":"mike","set":{
                "agent_id":"new","chat_cursor":{"latest":1,"read_through":0},
                "chat_cursor_message_id":"first"
            }}),
        );
        d.until("older snapshot held", |_| {
            host.requests("GET", "/agents/snapshot").len() > before
        });
        assert!(popups(&mut d, &host, &[read.clone(), replay.clone(), read]).is_empty());
        let original = d.engine.roster().find("mike").unwrap();
        assert_eq!(original.agent_id, "a2");
        assert!(original.unread, "a different agent was read");
        host.control("/__control/hold-roster", json!({"hold":false}));
        d.until("first stale snapshot", |e| {
            e.roster().find("mike").is_some_and(|r| r.agent_id == "new")
        });
        assert!(
            !d.engine.roster().find("mike").unwrap().unread,
            "the read predates this roster response"
        );
        host.control(
            "/__control/agent",
            json!({"session":"rachel","set":{"muted":true}}),
        );
        d.until("release all pending notifications", |e| {
            e.roster().find("rachel").unwrap().muted
        });
        assert!(
            !d.changes
                .iter()
                .any(|c| matches!(c,Change::Notification(p) if p.session=="mike"))
        );
        assert!(host.requests("POST", "/chat-read").is_empty());
    }
    let mut d = Driver::with_transcript_cache(&host.base, &cache);
    d.connect();
    assert!(!d.engine.roster().find("mike").unwrap().unread);
    assert!(popups(&mut d, &host, std::slice::from_ref(&replay)).is_empty());
    replay["notification_id"] = json!("new-second");
    replay["event_seq"] = json!(4);
    replay["chat_cursor"] = json!({"latest":2,"read_through":1});
    assert_eq!(popups(&mut d, &host, &[replay]).len(), 1);
    assert!(d.engine.roster().find("mike").unwrap().unread);
    drop(d);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn a_retired_owners_read_only_covers_its_own_popup() {
    let host = Host::start_with("former-banner", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    let first = question("former");
    assert_eq!(popups(&mut d, &host, &[first]), ["former"]);
    let old_order = d
        .changes
        .iter()
        .find_map(|c| match c {
            Change::Notification(p) if p.session == "mike" => p.notification.order.clone(),
            _ => None,
        })
        .unwrap();
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{
            "agent_id":"new","chat_cursor":{"latest":1,"read_through":0}
        }}),
    );
    d.until("new agent listed", |e| {
        e.roster().find("mike").is_some_and(|r| r.agent_id == "new")
    });
    let receipt = json!({"type":"agent-focus","agent_id":"a2","session":"mike",
                         "read_through_ms":60,"read_through_seq":8,"order_epoch":"start",
                         "chat_cursor":{"latest":1,"read_through":1}});
    let focused = d.engine.roster().find("mike").unwrap().focused;
    let mut current = question("current");
    current["agent_id"] = json!("new");
    assert_eq!(popups(&mut d, &host, &[receipt, current]), ["current"]);
    let targets: Vec<_> = d
        .changes
        .iter()
        .filter_map(|c| match c {
            Change::NotificationRead(session, _, target) if session == "mike" => Some(target),
            _ => None,
        })
        .collect();
    assert_eq!(targets.len(), 1, "retired chat still has a banner");
    let new_order = d
        .changes
        .iter()
        .find_map(|c| match c {
            Change::Notification(p) if p.session == "mike" => p.notification.order.clone(),
            _ => None,
        })
        .unwrap();
    assert!(targets[0].covers(Some(&old_order), "former"));
    assert!(!targets[0].covers(Some(&new_order), "current"));
    let row = d.engine.roster().find("mike").unwrap();
    assert!(row.unread);
    assert_eq!(row.focused, focused);
}

#[test]
fn keyboard_attention_waits_for_the_new_owners_question() {
    let host = Host::start_with("attention-owner", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    let item = json!({
        "id":"old","decision_id":"old","session":"mike","agent_id":"a2",
        "kind":"decision","title":"Continue?","revision":1
    });
    host.control("/__control/attention", json!({"items":[item]}));
    d.until("pending for original owner", |e| {
        e.pending_attention_sessions().any(|s| s == "mike")
    });
    assert_eq!(d.engine.next_attention_session(), "mike");
    host.control("/__control/agent", json!({"session":"mike","set":{
        "agent_id":"replacement","latest_state":"done","chat_cursor":{"latest":1,"read_through":1}
    }}));
    d.until("replacement on the roster", |e| {
        e.roster()
            .find("mike")
            .is_some_and(|r| r.agent_id == "replacement")
    });
    assert!(
        d.engine
            .attention_items()
            .iter()
            .any(|i| i["decision_id"] == "old")
    );
    assert!(!d.engine.pending_attention_sessions().any(|s| s == "mike"));
    assert!(!d.engine.attention_queue().iter().any(|s| s == "mike"));
    assert_ne!(d.engine.next_attention_session(), "mike");
    for (id, owner) in [("current", "replacement"), ("legacy", "")] {
        let mut next = item.clone();
        next["id"] = json!(id);
        next["decision_id"] = json!(id);
        next["agent_id"] = json!(owner);
        host.control("/__control/attention", json!({"items":[next]}));
        d.until("new attention list", |e| {
            e.attention_items().iter().any(|i| i["decision_id"] == id)
        });
        assert!(d.engine.pending_attention_sessions().any(|s| s == "mike"));
        assert_eq!(d.engine.next_attention_session(), "mike");
    }
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn replay_history_is_migrated_once_and_never_rewritten_by_a_cursor_burst() {
    use clarp_core::transcript_cache::TranscriptCache;
    for prior in [0, 20_000] {
        let host = Host::start_with("question-cache", &["--chat-read-cursor"]);
        let home =
            std::env::temp_dir().join(format!("clarp-history-{}-{prior}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let cache = TranscriptCache::new(home.join("notification-reads"));
        let previous: Vec<_> = (0..prior)
            .map(|n| ("mike", format!("question-{n}"), 1))
            .collect();
        let old = json!({"decision_notices":previous});
        cache
            .save("fake-host-1", "reads", old.as_object().unwrap())
            .unwrap();
        let mut d = Driver::with_transcript_cache(&host.base, &home);
        d.connect();
        d.engine.select(&Session::new("rachel"));
        let file = std::fs::read_dir(cache.root())
            .unwrap()
            .filter_map(Result::ok)
            .find_map(|entry| {
                let data: Value =
                    serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
                (data["session"] == "decision-notices").then(|| entry.path())
            })
            .unwrap();
        let before = std::fs::metadata(&file).unwrap();
        let burst:Vec<_>=(1..=100).map(|n|json!({"type":"chat-unread","event":"reply","session":"mike",
            "agent_id":"a2","unread":true,"alert":false,"chat_cursor":{"latest":n,"read_through":0}})).collect();
        let start = std::time::Instant::now();
        assert!(popups(&mut d, &host, &burst).is_empty());
        let duration = start.elapsed();
        let after = std::fs::metadata(&file).unwrap();
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        let reads = cache.load("fake-host-1", "reads");
        assert!(!reads.contains_key("decision_notices"));
        assert_eq!(reads["chat_cursors"]["a2"]["chat_cursor"]["latest"], 100);
        let history = cache.load("fake-host-1", "decision-notices");
        assert_eq!(history["decision_notices"].as_array().unwrap().len(), prior);
        println!(
            "history={prior} bytes={} cursor_events=100 elapsed_ms={} history_rewrites=0",
            after.len(),
            duration.as_millis()
        );
        if prior > 0 {
            assert!(popups(&mut d, &host, &[question("question-1")]).is_empty());
        }
        drop(d);
        std::fs::remove_dir_all(home).unwrap();
    }
}
