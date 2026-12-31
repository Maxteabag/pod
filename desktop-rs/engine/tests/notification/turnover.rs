//! The roster, individual row, log and notification stream can each arrive first.
//! Use server-side barriers so no assertion depends on a race against a sleep.
use clarp_core::chat_key::Session;
use super::{Change, Driver, Host, Value, json, popups, question};
#[path = "verification.rs"]
mod verification;

const RELEASE: &str = "/__control/hold-notification-response";
const ROSTER: &str = "/__control/hold-roster";
const HOME: &str = "fake-host-1";

fn connected(name: &str) -> (Host, Driver) {
    let host = Host::start_with(name, &["--chat-read-cursor"]);
    host.control("/__control/roster-rows", json!({"fields":true,"row":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    d.until("verified original", |e| {
        e.notification_target_matches("mike", HOME, "a2")
    });
    (host, d)
}

fn change(host: &Host) {
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{
            "agent_id":"next","conversation_id":"conversation-next","head_revision":1,
            "chat_cursor":{"latest":1,"read_through":0},"chat_cursor_message_id":"first"
        }}),
    );
}

fn listed(d: &mut Driver) {
    d.until("new owner", |e| {
        e.roster()
            .find("mike")
            .is_some_and(|r| r.agent_id == "next")
    });
}

fn barrier(d: &mut Driver, host: &Host) {
    host.control(
        "/__control/agent",
        json!({"session":"rachel","set":{"muted":true}}),
    );
    d.until("snapshot after turnover", |e| {
        e.roster().find("rachel").is_some_and(|r| r.muted)
    });
}

fn current(name: &str, seq: u64) -> Value {
    let mut item = question(name);
    item["agent_id"] = json!("next");
    item["artifact_id"] = json!(format!("card-{name}"));
    item["event_seq"] = json!(seq);
    item
}

fn decision_item(name: &str, owner: &str) -> Value {
    json!({"artifact_id":format!("card-{name}"),"type":"decision","status":"ready",
        "session":"mike","agent_id":owner,"title":"Question","updated_at":1000,"created_at":999,
        "decision":{"decision_id":name,"revision":3,"status":"pending","question":"Choose?",
            "response_type":"approval"}})
}

fn load_card(host: &Host, d: &mut Driver, item: &Value) {
    host.control(
        "/__control/artifacts",
        json!({"session":"mike","artifacts":[item]}),
    );
    d.engine.load_updates();
    d.until("the card is in Updates", |e| {
        e.update_artifacts().iter().any(|a| {
            a["artifact_id"] == item["artifact_id"]
                && a["decision"]["status"] == item["decision"]["status"]
        })
    });
}

#[test]
fn a_legacy_receipt_during_reconnect_covers_the_same_alert_before_and_after_the_probe() {
    for downgrade in [false, true] {
        let host = if downgrade {
            Host::start_with("downgrade-read", &["--chat-read-cursor"])
        } else {
            Host::start("legacy-read")
        };
        let mut d = Driver::new(&host.base);
        d.connect();
        d.engine.select(&Session::new("rachel"));
        d.until("ready for a legacy read", |e| {
            e.notification_target_matches("mike", HOME, "a2")
        });
        let mut alert = json!({"type":"user-notification","event":"reply","alert":true,"unread":true,
            "session":"mike","agent_id":"a2","preview":"Pending","notification_id":"first",
            "order_epoch":"legacy","event_at_ms":9,"event_seq":2});
        if !downgrade {
            assert_eq!(popups(&mut d, &host, std::slice::from_ref(&alert)).len(), 1);
            assert!(d.engine.roster().find("mike").unwrap().unread);
        }
        host.control(
            "/__control/chat-read-feature",
            json!({"enabled":false,"hold":true}),
        );
        host.control("/__control/outage", json!({"seconds":0.05}));
        d.until("probe held", |e| {
            e.notification_check("mike", HOME).is_some()
        });
        let probe = d.engine.notification_check("mike", HOME).unwrap();
        let mut events = Vec::new();
        if downgrade {
            events.push(alert.clone())
        }
        events.push(json!({"type":"chat-read","session":"mike","agent_id":"a2",
            "order_epoch":"legacy","read_through_ms":9,"read_through_seq":3}));
        assert!(popups(&mut d, &host, &events).is_empty());
        host.control("/__control/chat-read-feature", json!({"enabled":false}));
        d.until("probe complete", |e| {
            e.notification_check_finished("mike", probe)
        });
        barrier(&mut d, &host);
        assert!(
            !d.engine.roster().find("mike").unwrap().unread,
            "legacy read during downgrade={downgrade}"
        );
        assert!(
            !d.changes
                .iter()
                .any(|c| matches!(c,Change::Notification(p) if p.session=="mike"))
        );
        alert["notification_id"] = json!("fresh-event-id");
        assert!(popups(&mut d, &host, std::slice::from_ref(&alert)).is_empty());
        alert["event_seq"] = json!(4);
        alert["notification_id"] = json!("later");
        assert_eq!(popups(&mut d, &host, &[alert]).len(), 1);
    }
}

#[test]
fn an_old_portrait_row_cannot_replace_the_new_owner_after_a_snapshot() {
    let (host, mut d) = connected("held-row");
    let path = "/agents/mike";
    host.control(RELEASE, json!({"path":path}));
    host.control(
        "/__control/event",
        json!({"type":"agent-roster","kind":"portrait-selected",
        "session":"mike","agent_id":"a2"}),
    );
    d.until("earlier row is captured", |_| {
        !host.requests("HELD", path).is_empty()
    });
    change(&host);
    listed(&mut d);
    assert!(d.engine.roster().find("mike").unwrap().unread);
    host.control(ROSTER, json!({"hold":true}));
    // The new snapshot supersedes the old request. A later portrait
    // invalidation queues one row read behind it, so seeing that request
    // proves the held reply drained without requiring another snapshot.
    let before = host.requests("GET", path).len();
    host.control(
        "/__control/event",
        json!({"type":"agent-roster", "kind":"portrait-selected",
               "session":"mike", "agent_id":"next"}),
    );
    host.control(RELEASE, json!({}));
    d.until("old row drained before refreshing the new owner", |e| {
        e.roster().find("mike").is_some_and(|a| a.agent_id == "a2")
            || host.requests("GET", path).len() > before
    });
    let row = d.engine.roster().find("mike").unwrap();
    assert_eq!(row.agent_id, "next");
    assert!(row.unread);
    host.control(ROSTER, json!({"hold":false}));
    barrier(&mut d, &host);
    assert_eq!(d.engine.roster().find("mike").unwrap().agent_id, "next");
}

#[test]
fn a_vacant_route_is_not_verified_for_open_and_its_http_receipt_still_clears() {
    let (host, mut d) = connected("vacant-owner");
    assert_eq!(popups(&mut d, &host, &[question("old")]), ["old"]);
    host.control(
        "/__control/chat-read-receipt",
        json!({"hold":true,"order_epoch":"start",
        "read_through_ms":60,"read_through_seq":8,"chat_cursor":{"latest":1,"read_through":1}}),
    );
    d.engine.mark_notification_read("mike", HOME, "a2");
    d.until("explicit guarded read reached the Host", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    d.engine.release_agent("mike");
    d.until("vacant", |e| e.roster().find("mike").is_none());
    let verified = d.engine.notification_target_matches("mike", HOME, "a2");
    host.control("/__control/release-chat-read", json!({}));
    d.until_within(
        "the delayed HTTP receipt alone clears the old banner",
        std::time::Duration::from_secs(15),
        |_, changes| {
            changes
                .iter()
                .any(|c| matches!(c,Change::NotificationRead(s,_,_) if s=="mike"))
        },
    );
    assert_eq!(
        host.requests("POST", "/chat-read")[0]["body"],
        json!({"session":"mike","if_agent_id":"a2"})
    );
    assert!(
        !verified,
        "a deleted agent cannot be opened by its previous name"
    );
    assert_eq!(d.engine.selected_session(), "rachel");
}

#[test]
fn a_previous_transcript_cannot_suppress_an_alert_for_the_new_owner() {
    let (host, mut d) = connected("mounted-owner");
    d.engine.select(&Session::new("mike"));
    d.until("original conversation", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "c-mike" && !c.is_empty())
    });
    let selected = |d: &Driver| {
        d.changes
            .iter()
            .find_map(|c| match c {
                Change::Notification(p) if p.session == "mike" => Some(p.selected),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(popups(&mut d, &host, &[question("original")]), ["original"]);
    assert!(selected(&d));
    host.control(RELEASE, json!({"path":"/log"}));
    change(&host);
    listed(&mut d);
    assert_eq!(popups(&mut d, &host, &[current("new", 8)]), ["new"]);
    assert!(
        !selected(&d),
        "the visible pane still belongs to the previous chat"
    );
    host.control(RELEASE, json!({}));
    d.until("replacement transcript", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "conversation-next")
    });
    assert_eq!(
        popups(&mut d, &host, &[current("next-question", 9)]),
        ["next-question"]
    );
    assert!(selected(&d));
}

#[test]
fn previous_decision_panels_and_counts_stay_out_of_a_reused_chat() {
    let (host, mut d) = connected("chat-cards");
    load_card(&host, &mut d, &decision_item("old", "a2"));
    assert_eq!(d.engine.artifact_count_for_session("mike"), 1);
    change(&host);
    listed(&mut d);
    assert!(!d.engine.update_artifacts().is_empty());
    assert!(
        d.engine.artifacts_for_session("mike").is_empty(),
        "old owner's card"
    );
    let mut visited = 0;
    d.engine.for_each_session_artifact("mike", |_| visited += 1);
    assert_eq!(
        (d.engine.artifact_count_for_session("mike"), visited),
        (0, 0)
    );
    load_card(&host, &mut d, &decision_item("active", "next"));
    assert_eq!(d.engine.artifact_count_for_session("mike"), 1);
}

#[test]
fn closing_a_deferred_question_blocks_the_first_popup_and_its_replay() {
    let (host, mut d) = connected("closed-while-pending");
    let item = decision_item("early", "next");
    load_card(&host, &mut d, &item);
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    change(&host);
    d.until("old snapshot held", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    let mut pending = current("early", 9);
    assert!(popups(&mut d, &host, std::slice::from_ref(&pending)).is_empty());
    let mut closed = item;
    closed["decision"]["status"] = json!("cancelled");
    closed["decision"]["revision"] = json!(4);
    closed["status"] = json!("completed");
    closed["updated_at"] = json!(2000);
    load_card(&host, &mut d, &closed);
    d.until("updated card fetched", |_| {
        !host
            .requests("RESPONSE", "/artifacts/card-early")
            .is_empty()
    });
    host.control(ROSTER, json!({"hold":false}));
    listed(&mut d);
    barrier(&mut d, &host);
    assert!(
        !d.changes
            .iter()
            .any(|c| matches!(c,Change::Notification(p) if p.notification.decision_id=="early")),
        "a deferred popup outlived the decision"
    );
    pending["notification_id"] = json!("other-copy");
    assert_eq!(
        popups(&mut d, &host, &[pending, current("later", 10)]),
        ["later"]
    );
}

#[test]
fn two_questions_on_opposite_sides_of_the_first_snapshot_keep_their_order() {
    let (host, mut d) = connected("two-questions");
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    change(&host);
    d.until("replacing the old owner", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    assert!(popups(&mut d, &host, &[current("early", 9)]).is_empty());
    host.control(ROSTER, json!({"once":true}));
    listed(&mut d);
    d.until("the fresh snapshot is still held", |_| {
        host.requests("GET", "/agents/snapshot").len() > before + 1
    });
    popups(&mut d, &host, &[current("later", 10)]);
    host.control(ROSTER, json!({}));
    barrier(&mut d, &host);
    let order: Vec<_> = d
        .changes
        .iter()
        .filter_map(|event| match event {
            Change::Notification(p) if p.session == "mike" => {
                Some(p.notification.decision_id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["early", "later"]);
}

#[test]
fn a_restart_before_the_first_matching_roster_preserves_the_early_read() {
    let host = Host::start_with("restart-before-owner", &["--chat-read-cursor"]);
    let cache = std::env::temp_dir().join(format!("clarp-early-owner-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        d.engine.select(&Session::new("rachel"));
        host.control(ROSTER, json!({"hold":true}));
        let before = host.requests("GET", "/agents/snapshot").len();
        change(&host);
        d.until("matching roster unavailable", |_| {
            host.requests("GET", "/agents/snapshot").len() > before
        });
        let read = json!({"type":"chat-read","session":"mike","agent_id":"next",
            "order_epoch":"start","read_through_ms":60,"read_through_seq":10,
            "chat_cursor":{"latest":1,"read_through":1}});
        assert!(popups(&mut d, &host, &[read]).is_empty());
        assert_eq!(d.engine.roster().find("mike").unwrap().agent_id, "a2");
    }
    host.control(ROSTER, json!({}));
    let mut d = Driver::with_transcript_cache(&host.base, &cache);
    d.connect();
    listed(&mut d);
    assert!(!d.engine.roster().find("mike").unwrap().unread);
    assert_eq!(
        popups(&mut d, &host, &[current("read", 9), current("later", 11)]),
        ["later"]
    );
    drop(d);
    std::fs::remove_dir_all(cache).unwrap();
}

#[test]
fn a_delayed_answer_cannot_replace_a_more_recent_question() {
    for replace in [true, false] {
        let (host, mut d) = connected(if replace {
            "held-answer-replace"
        } else {
            "held-answer-same"
        });
        host.control(
            "/__control/attention",
            json!({"items":[{"id":"answer","decision_id":"answer",
            "session":"mike","agent_id":"a2","response_type":"approval","revision":3}]}),
        );
        d.until("original question available", |e| {
            e.attention_items()
                .iter()
                .any(|i| i["decision_id"] == "answer")
        });
        assert_eq!(popups(&mut d, &host, &[question("answer")]), ["answer"]);
        let path = "/decisions/answer/resolve";
        host.control(RELEASE, json!({"path":path}));
        assert!(d.engine.answer_popup(
            "mike",
            (HOME, "a2"),
            "answer",
            Some(3),
            "approval",
            "accepted"
        ));
        d.until("successful answer response held", |_| {
            !host.requests("HELD", path).is_empty()
        });
        if replace {
            change(&host);
            listed(&mut d);
        }
        let mut live = current("live", 10);
        if !replace {
            live["agent_id"] = json!("a2");
        }
        assert_eq!(popups(&mut d, &host, &[live]), ["live"]);
        d.changes.clear();
        host.control(RELEASE, json!({}));
        d.until("previous answer consumed", |e| {
            !e.update_action_pending("decision", "answer")
        });
        assert!(
            !d.changes
                .iter()
                .any(|c| matches!(c,Change::Notification(p) if p.session=="mike")),
            "old undo feedback displaced a new question, replacement={replace}"
        );
    }
}

#[test]
fn a_legacy_question_preserves_its_unread_flag_while_server_info_is_held() {
    let host = Host::start("held-legacy-question");
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    d.until("connected before outage", |e| {
        e.notification_target_matches("mike", HOME, "a2")
    });
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":false,"hold":true}),
    );
    host.control("/__control/outage", json!({"seconds":0.05}));
    d.until("legacy negotiation held", |e| {
        e.notification_check("mike", HOME).is_some()
    });
    let probe = d.engine.notification_check("mike", HOME).unwrap();
    let early = json!({"type":"user-notification","event":"reply","session":"mike","alert":true,
        "unread":true,"notification_id":"first","order_epoch":"one","event_at_ms":42,"event_seq":1});
    let mut later = early.clone();
    later["notification_id"] = json!("second");
    later["decision_id"] = json!("question");
    later["event_seq"] = json!(2);
    popups(&mut d, &host, &[early, later]);
    let read = json!({"type":"chat-read","session":"mike","order_epoch":"one","read_through_ms":42,"read_through_seq":1});
    popups(&mut d, &host, &[read]);
    host.control("/__control/chat-read-feature", json!({"enabled":false}));
    d.until("legacy contract confirmed", |e| {
        e.notification_check_finished("mike", probe)
    });
    assert!(
        d.engine.roster().find("mike").unwrap().unread,
        "legacy evidence at position two"
    );
    popups(
        &mut d,
        &host,
        &[json!({"type":"chat-read","session":"mike","decision_id":"question"})],
    );
    assert!(!d.engine.roster().find("mike").unwrap().unread);
}

#[test]
fn a_late_undo_cannot_put_the_previous_owners_question_over_the_current_one() {
    let (host, mut d) = connected("held-undo");
    let has_question = |e: &clarp_engine::Engine| {
        e.attention_items()
            .iter()
            .any(|i| i["decision_id"] == "restore")
    };
    host.control(
        "/__control/attention",
        json!({"items":[{"id":"restore","decision_id":"restore",
        "session":"mike","agent_id":"a2","response_type":"approval","revision":3}]}),
    );
    d.until("original question listed", has_question);
    assert_eq!(popups(&mut d, &host, &[question("restore")]), ["restore"]);
    assert!(d.engine.answer_popup(
        "mike",
        (HOME, "a2"),
        "restore",
        Some(3),
        "approval",
        "accepted"
    ));
    d.until_within("answer held",std::time::Duration::from_secs(20),|e,changes|{
        !has_question(e) && !e.updates_loading() && changes.iter().any(|c|
            matches!(c, Change::Notification(p) if p.notification.response_type=="answered" && p.notification.revision==Some(4)))
    });
    let path = "/decisions/restore/undo";
    host.control(RELEASE, json!({"path":path}));
    assert!(
        d.engine
            .answer_popup("mike", (HOME, "a2"), "restore", Some(4), "answered", "undo")
    );
    d.until("undo committed but the response is still held", |e| {
        !host.requests("HELD", path).is_empty() && has_question(e) && !e.updates_loading()
    });
    change(&host);
    listed(&mut d);
    assert_eq!(popups(&mut d, &host, &[current("current", 9)]), ["current"]);
    let before = host.requests("GET", "/attention").len();
    d.changes.clear();
    host.control(RELEASE, json!({}));
    d.until("Undo response triggered the Updates refresh", |_| {
        host.requests("GET", "/attention").len() > before
    });
    assert!(
        !d.changes
            .iter()
            .any(|c| matches!(c,Change::Notification(p) if p.session=="mike"))
    );
    assert_eq!(host.requests("POST", path).len(), 1);
}
