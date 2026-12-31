//! Exercise ownership when one service response is held across an independent stream.
use clarp_core::chat_key::Session;
use super::*;
use clarp_engine::ClickState;

#[path = "archive_races.rs"]
mod archive_races;

fn verify_click(
    d: &mut Driver,
    session: &str,
    host: &str,
    agent: &str,
    mut state: ClickState,
) -> ClickState {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while matches!(
        state,
        ClickState::CheckingHost(_) | ClickState::CheckingOwner(_, _)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "click stalled at {state:?}"
        );
        d.settle(std::time::Duration::from_millis(5));
        state = d
            .engine
            .check_notification_click(session, host, agent, Some(state));
    }
    state
}

fn probe(host: &Host, d: &mut Driver, modern: bool) -> u64 {
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":modern,"hold":true}),
    );
    host.control("/__control/outage", json!({"seconds":0.05}));
    d.until("the reconnected stream is checking the Host", |e| {
        e.notification_check("mike", HOME).is_some()
    });
    d.engine.notification_check("mike", HOME).unwrap()
}

fn confirm(host: &Host, d: &mut Driver, modern: bool, id: u64) {
    host.control("/__control/chat-read-feature", json!({"enabled":modern}));
    d.until("the same Host is confirmed", |e| {
        e.notification_check_finished("mike", id)
    });
}

fn active_only(name: &str) -> (Host, Driver) {
    let host = Host::start_with(name, &["--chat-read-cursor"]);
    host.control("/__control/roster-rows", json!({"active_only":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    d.until("the Host supports a separate archive", |e| {
        e.snapshot_without_archived()
    });
    assert_eq!(popups(&mut d, &host, &[question("waiting")]), ["waiting"]);
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{"archived_at":1700000000}}),
    );
    d.until("archived away from this computer", |e| {
        e.roster().find("mike").is_none() && e.archived_count() == 1
    });
    assert!(d.engine.archived().find("mike").is_none());
    (host, d)
}

#[test]
fn a_cached_archive_page_cannot_authorize_a_click_after_deletion() {
    let (host, mut d) = active_only("archived-owner");
    d.engine.set_archived_open(true);
    d.until("archive loaded", |e| {
        e.archived()
            .find("mike")
            .is_some_and(|a| a.agent_id == "a2")
    });
    d.engine.set_archived_open(false);
    host.control("/__control/remove-agent", json!({"session":"mike"}));
    d.until("deletion count known", |e| e.archived_count() == 0);
    host.control(
        "/__control/add-agent",
        json!({"session":"mike","persona":"Next","announce":false}),
    );
    assert!(
        !d.engine.notification_target_matches("mike", HOME, "a2"),
        "a stale archived row authorized Open"
    );
    let state = d.engine.check_notification_click("mike", HOME, "a2", None);
    assert_eq!(
        verify_click(&mut d, "mike", HOME, "a2", state),
        ClickState::Rejected
    );
    assert_eq!(d.engine.selected_session(), "rachel");
}

#[test]
fn an_unlisted_archived_chat_opens_only_after_the_original_host_verifies_its_owner() {
    let (host, mut d) = active_only("archive-lookup");
    assert!(!d.engine.notification_target_matches("mike", HOME, "a2"));
    assert_eq!(
        d.engine
            .check_notification_click("mike", "different", "a2", None),
        ClickState::Rejected
    );
    let before = host.requests("GET", "/agents/mike").len();
    let first = d.engine.check_notification_click("mike", HOME, "a2", None);
    assert!(matches!(first, ClickState::CheckingOwner(..)));
    assert_eq!(
        verify_click(&mut d, "mike", HOME, "a2", first),
        ClickState::Ready
    );
    assert_eq!(host.requests("GET", "/agents/mike").len(), before + 1);
    assert!(d.engine.notification_target_matches("mike", HOME, "a2"));
    assert_eq!(
        d.engine
            .check_notification_click("mike", HOME, "a2", Some(first)),
        ClickState::Rejected
    );
    d.engine.select(&Session::new("mike"));
    d.until("verified archived log", |e| {
        e.transcript_identity("mike") == Some((HOME, "a2", "c-mike"))
    });
    barrier(&mut d, &host);
    assert_eq!(d.engine.selected_session(), "mike");
    assert!(d.engine.roster().find("mike").is_none());
    assert!(d.engine.archived().find("mike").is_none());
    assert_eq!(d.engine.chat_name("mike"), "Mike");
    d.engine.mark_notification_read("mike", HOME, "a2");
    d.until("guarded read for archived route", |_| {
        host.requests("POST", "/chat-read")
            .iter()
            .any(|r| r["body"] == json!({"session":"mike","if_agent_id":"a2"}))
    });
    host.control("/__control/remove-agent", json!({"session":"mike"}));
    d.until("archived agent deleted", |e| {
        e.archived_count() == 0 && e.selected_session() != "mike"
    });
    let missing = d.engine.check_notification_click("mike", HOME, "a2", None);
    assert_eq!(
        verify_click(&mut d, "mike", HOME, "a2", missing),
        ClickState::Rejected
    );
}

#[test]
fn a_click_lookup_cannot_cross_a_deletion_or_a_new_stream() {
    for deleted in [true, false] {
        let (host, mut d) = active_only(if deleted {
            "lookup-delete"
        } else {
            "lookup-reconnect"
        });
        let path = "/agents/mike";
        host.control(RELEASE, json!({"path":path}));
        let first = d.engine.check_notification_click("mike", HOME, "a2", None);
        assert!(matches!(first, ClickState::CheckingOwner(..)));
        d.until("owner captured by the old response", |_| {
            !host.requests("HELD", path).is_empty()
        });
        if deleted {
            host.control("/__control/remove-agent", json!({"session":"mike"}));
            d.until("the archive entry disappeared", |e| e.archived_count() == 0);
        } else {
            let id = probe(&host, &mut d, true);
            confirm(&host, &mut d, true, id);
        }
        host.control(RELEASE, json!({}));
        assert_eq!(
            verify_click(&mut d, "mike", HOME, "a2", first),
            ClickState::Rejected
        );
        assert_eq!(d.engine.selected_session(), "rachel");
        assert!(host.requests("POST", "/chat-read").is_empty());
    }
}

#[test]
fn an_empty_replacement_conversation_cannot_claim_the_previous_transcript() {
    let (host, mut d) = connected("empty-new-log");
    d.engine.select(&Session::new("mike"));
    d.until("A displayed", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "c-mike" && !c.is_empty())
    });
    host.control(RELEASE, json!({"path":"/log"}));
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{
            "agent_id":"next","conversation_id":"","head_revision":0
        }}),
    );
    listed(&mut d);
    assert_eq!(popups(&mut d, &host, &[current("first", 10)]), ["first"]);
    assert!(
        d.engine
            .conversation("mike")
            .is_some_and(|c| c.conversation_id() == "c-mike")
    );
    assert!(
        d.changes.iter().any(|c| matches!(c,Change::Notification(p)
        if p.notification.decision_id=="first" && !p.selected)),
        "B's alert was suppressed by A's rows"
    );
    host.control(RELEASE, json!({}));
}

#[test]
fn a_new_log_before_the_roster_cannot_take_the_old_owners_card() {
    let (host, mut d) = connected("new-log-first");
    d.engine.select(&Session::new("mike"));
    d.until("A shown", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "c-mike" && !c.is_empty())
    });
    load_card(&host, &mut d, &decision_item("first", "a2"));
    assert_eq!(d.engine.artifact_count_for_session("mike"), 1);
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    change(&host);
    d.until("old identity cached", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    d.engine.refresh_session(&Session::new("mike"));
    d.until("B log arrived", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "conversation-next")
    });
    assert_eq!(d.engine.roster().find("mike").unwrap().agent_id, "a2");
    assert!(
        d.engine.artifacts_for_session("mike").is_empty(),
        "A's card was attached to B's log"
    );
    host.control(ROSTER, json!({}));
    listed(&mut d);
    load_card(&host, &mut d, &decision_item("last", "next"));
    assert_eq!(d.engine.artifacts_for_session("mike").len(), 1);
}

#[test]
fn an_earlier_legacy_read_covers_a_question_replayed_during_the_probe() {
    let host = Host::start("earlier-legacy-read");
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    d.until("legacy confirmation", |e| {
        e.notification_target_matches("mike", HOME, "a2")
    });
    host.control(
        "/__control/chat-read-receipt",
        json!({"hold":true,"order_epoch":"start",
        "read_through_ms":60,"read_through_seq":8}),
    );
    d.engine.mark_popup_read("mike", HOME);
    d.until("explicit read before disconnect", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    let generation = probe(&host, &mut d, false);
    host.control("/__control/release-chat-read", json!({}));
    d.until_within(
        "legacy ordered HTTP result",
        std::time::Duration::from_secs(15),
        |_, changes| {
            changes
                .iter()
                .any(|c| matches!(c, Change::NotificationRead(s,_,_) if s=="mike"))
        },
    );
    assert!(
        popups(&mut d, &host, &[question("already-read")]).is_empty(),
        "a covered legacy question replayed"
    );
    confirm(&host, &mut d, false, generation);
    assert!(
        !d.changes
            .iter()
            .any(|c| matches!(c, Change::Notification(p) if p.session=="mike"))
    );
    let mut fresh = question("later");
    fresh["event_seq"] = json!(9);
    assert_eq!(popups(&mut d, &host, &[fresh]), ["later"]);
}

fn ordered_while_held(later_question: bool) {
    let (host, mut d) = connected(if later_question {
        "probe-questions"
    } else {
        "probe-reply"
    });
    let generation = probe(&host, &mut d, true);
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    change(&host);
    d.until("matching roster started", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    assert!(popups(&mut d, &host, &[current("earlier", 9)]).is_empty());
    host.control(ROSTER, json!({}));
    listed(&mut d);
    barrier(&mut d, &host);
    let later = if later_question {
        current("later", 10)
    } else {
        json!({
            "type":"user-notification","event":"needs_you","session":"mike","agent_id":"next",
            "unread":true,"alert":true,"source_message_id":"first","notification_id":"answer",
            "preview":"A later reply","order_epoch":"start","event_seq":10,"event_at_ms":60,
            "chat_cursor":{"latest":1,"read_through":0}
        })
    };
    popups(&mut d, &host, &[later]);
    confirm(&host, &mut d, true, generation);
    let order: Vec<_> = d
        .changes
        .iter()
        .filter_map(|c| match c {
            Change::Notification(p) if p.session == "mike" => {
                p.notification.order.as_ref().map(|o| o.position.1)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        [9, 10],
        "a newer banner overtook a verified waiting question"
    );
}

#[test]
fn a_later_question_cannot_overtake_an_earlier_one_waiting_for_identity() {
    ordered_while_held(true);
}

#[test]
fn a_later_reply_cannot_overtake_a_question_waiting_for_identity() {
    ordered_while_held(false);
}

#[test]
fn a_valid_undo_survives_only_a_same_host_reconnect() {
    undo_on_reconnect(false);
}

#[test]
fn an_expired_undo_cannot_be_revived_by_a_late_handshake() {
    undo_on_reconnect(true);
}

fn undo_on_reconnect(expired: bool) {
    let (host, mut d) = connected(if expired {
        "expired-hold"
    } else {
        "held-undo-reconnect"
    });
    host.control(
        "/__control/attention",
        json!({"items":[{"id":"mine","decision_id":"mine",
        "session":"mike","agent_id":"a2","response_type":"approval","revision":3}]}),
    );
    d.until("pending", |e| {
        e.attention_items()
            .iter()
            .any(|i| i["decision_id"] == "mine")
    });
    assert_eq!(popups(&mut d, &host, &[question("mine")]), ["mine"]);
    let path = "/decisions/mine/resolve";
    host.control(RELEASE, json!({"path":path, "expired":expired}));
    assert!(d.engine.answer_popup(
        "mike",
        (HOME, "a2"),
        "mine",
        Some(3),
        "approval",
        "accepted"
    ));
    d.until("held answer committed", |_| {
        !host.requests("HELD", path).is_empty()
    });
    let id = probe(&host, &mut d, true);
    d.changes.clear();
    host.control(RELEASE, json!({}));
    d.until("answer returned during the probe", |e| {
        !e.update_action_pending("decision", "mine")
    });
    let offers = |d: &Driver| {
        d.changes
            .iter()
            .filter(|c| {
                matches!(c,Change::Notification(p)
        if p.notification.response_type=="answered" && p.notification.decision_id=="mine")
            })
            .count()
    };
    assert_eq!(offers(&d), 0);
    confirm(&host, &mut d, true, id);
    if expired {
        assert_eq!(offers(&d), 0);
        assert!(
            !d.engine
                .answer_popup("mike", (HOME, "a2"), "mine", Some(4), "answered", "undo")
        );
        assert!(host.requests("POST", "/decisions/mine/undo").is_empty());
        return;
    }
    assert_eq!(offers(&d), 1, "the same owner can still use Undo");
    assert!(
        d.engine
            .answer_popup("mike", (HOME, "a2"), "mine", Some(4), "answered", "undo")
    );
    d.until("Undo sent", |_| {
        !host.requests("POST", "/decisions/mine/undo").is_empty()
    });
}
