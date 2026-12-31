//! The normal engine receives SSE while a conditional read receipt is held.
//! The fixture's roster can then replay an older chat across two engine starts.
mod common;

use clarp_core::chat_key::Session;
use clarp_engine::Change;
use common::{Driver, Host};
use serde_json::{Value, json};
use std::time::Duration;

fn cursor(latest: u64, read: u64) -> Value {
    json!({"latest":latest,"read_through":read})
}

fn alert(latest: u64, read: u64, message: &str) -> Value {
    json!({"type":"user-notification", "session":"rachel", "agent_id":"a1",
        "event":"reply", "notification_id":format!("reply-{latest}"),"source_message_id":message,
        "order_epoch":"before", "event_at_ms":1000, "event_seq":latest,
        "unread":true,"badge":true,"alert":true,"chat_cursor":cursor(latest,read)})
}

fn receipt(latest: u64) -> Value {
    json!({"type":"chat-read","session":"rachel","agent_id":"a1",
        "order_epoch":"after","read_through_ms":2000,"read_through_seq":latest,
        "chat_cursor":cursor(latest,latest)})
}

fn deliver(d: &mut Driver, host: &Host, events: &[Value]) {
    d.changes.clear();
    for e in events {
        host.control("/__control/event", e.clone());
    }
    // A marker provides a deterministic ordering barrier without a sleep.
    host.control("/__control/event", json!({
        "type":"user-notification","session":"barrier","preview":"done","unread":false,"alert":true
    }));
    d.until_within("SSE barrier", Duration::from_secs(15), |_, changes| {
        changes
            .iter()
            .any(|c| matches!(c, Change::Notification(p) if p.session == "barrier"))
    });
}

fn unread(d: &Driver) -> bool {
    d.engine.roster().find("rachel").unwrap().unread
}

#[test]
fn visible_tail_guarded_receipt_and_offline_read() {
    let host = Host::start_with("chat-cursor", &["--chat-read-cursor"]);
    let cache = std::env::temp_dir().join(format!("clarp-chat-cursor-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    let mut d = Driver::with_transcript_cache(&host.base, &cache);
    d.connect();
    d.until("rendered chat", |e| {
        e.selected_session() == "rachel"
            && e.conversation("rachel")
                .is_some_and(|c| c.index_of("r2").is_some())
    });
    assert!(
        host.requests("POST", "/select").is_empty(),
        "startup is not an explicit read"
    );

    // Being selected does not imply reading, and an event can beat the log.
    let conversation = d.engine.conversation("rachel").unwrap();
    let mut early = alert(1, 0, "not-loaded");
    early["head_revision"] = json!(conversation.latest_revision());
    early["conversation_id"] = json!(conversation.conversation_id());
    deliver(&mut d, &host, &[early]);
    assert!(unread(&d));
    d.engine.read_visible_chat("rachel");
    d.engine.read_visible_chat("mike");
    deliver(&mut d, &host, &[alert(2, 0, "r2")]);
    assert!(unread(&d));
    assert!(host.requests("POST", "/chat-read").is_empty());

    // The UI now confirms it follows the visible end. Two frames, one POST.
    let mut held = receipt(2);
    held["hold"] = json!(true);
    host.control("/__control/chat-read-receipt", held);
    d.engine.read_visible_chat("rachel");
    d.engine.read_visible_chat("rachel");
    d.until("guarded POST", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["body"],
        json!({"session":"rachel","agent_id":"a1","if_latest":2})
    );
    deliver(&mut d, &host, &[alert(3, 0, "r3")]);
    host.control("/__control/release-chat-read", json!({}));
    d.until_within(
        "receipt through 2",
        Duration::from_secs(15),
        |_, changes| {
            changes
                .iter()
                .any(|c| matches!(c, Change::NotificationRead(s,_,_) if s == "rachel"))
        },
    );
    assert!(unread(&d), "receipt cannot cover 3");

    let mut foreign = receipt(3);
    foreign["server_instance_id"] = json!("another");
    let mut replaced = receipt(3);
    replaced["agent_id"] = json!("replacement");
    let mut malformed = receipt(3);
    malformed["chat_cursor"] = cursor(2, 3);
    let mut decision = receipt(3);
    decision["decision_id"] = json!("only-this-card");
    deliver(
        &mut d,
        &host,
        &[receipt(2), foreign, replaced, malformed, decision],
    );
    assert!(unread(&d));
    drop(d);

    // A different device read it while this desktop was away.
    host.control(
        "/__control/agent",
        json!({"session":"rachel", "set":{"chat_cursor":cursor(3,3)}}),
    );
    let mut d = Driver::with_transcript_cache(&host.base, &cache);
    d.connect();
    d.until("fresh roster clears old unread", |e| {
        e.roster().find("rachel").is_some_and(|r| !r.unread)
    });
    deliver(&mut d, &host, &[alert(3, 0, "r3"), receipt(2)]);
    assert!(!unread(&d));
    assert!(
        !d.changes
            .iter()
            .any(|c| matches!(c, Change::Notification(p) if p.session == "rachel"))
    );

    host.control(
        "/__control/agent",
        json!({"session":"rachel", "set":{"chat_cursor":cursor(2,1), "persona":"Old snapshot"}}),
    );
    d.until("old snapshot applied", |e| {
        e.roster()
            .find("rachel")
            .is_some_and(|r| r.persona == "Old snapshot")
    });
    assert!(!unread(&d), "an old snapshot must not resurrect reply 3");
    deliver(&mut d, &host, &[alert(4, 3, "r4"), receipt(3)]);
    assert!(unread(&d));
    deliver(&mut d, &host, &[receipt(4)]);
    assert!(!unread(&d));
    assert!(
        host.requests("POST", "/select").is_empty(),
        "neither restart marks the restored pane read"
    );
    drop(d);
    std::fs::remove_dir_all(&cache).unwrap();
}

#[test]
fn a_cursor_supersedes_old_badges_and_mute_hides_without_reading() {
    let host = Host::start_with("cursor-mute", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("mike"));
    d.until("passive focus", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"] == json!({"session":"mike","read":false}))
    });
    let mut old = alert(1, 0, "legacy");
    old.as_object_mut().unwrap().remove("chat_cursor");
    deliver(&mut d, &host, std::slice::from_ref(&old));
    assert!(unread(&d));
    deliver(&mut d, &host, &[receipt(2), old]);
    assert!(
        !unread(&d),
        "the durable count replaces the pre-upgrade mark"
    );
    let mut wrong_host = alert(7, 2, "foreign");
    wrong_host["server_id"] = json!("foreign");
    let mut report = alert(8, 2, "report");
    report["event"] = json!("helper_report");
    deliver(&mut d, &host, &[wrong_host, report]);
    assert!(!unread(&d));
    deliver(&mut d, &host, &[alert(3, 2, "latest")]);
    assert!(unread(&d));
    for (muted, role, visible) in [
        (true, "agent", false),
        (false, "agent", true),
        (false, "helper", false),
        (false, "agent", true),
    ] {
        host.control(
            "/__control/agent",
            json!({"session":"rachel", "set":{
                "role":role, "muted":muted, "chat_cursor":cursor(3, 2)
            }}),
        );
        d.until("roster projects unread eligibility", |e| {
            e.roster()
                .find("rachel")
                .is_some_and(|r| r.muted == muted && r.role == role && r.unread == visible)
        });
    }
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn a_downgrade_returns_to_legacy_reads_on_the_same_host() {
    let host = Host::start_with("cursor-downgrade", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("mike"));
    deliver(&mut d, &host, &[alert(3, 2, "r3")]);
    assert!(unread(&d));
    host.control("/__control/chat-read-feature", json!({"enabled":false}));
    d.changes.clear();
    d.engine.reconnect();
    d.until_within(
        "renegotiated feature",
        Duration::from_secs(15),
        |e, changes| {
            e.connected()
                && e.connection_state() == "live"
                && changes
                    .iter()
                    .any(|change| matches!(change, Change::ServerInfo))
        },
    );
    assert!(!unread(&d));
    let mut old = alert(4, 3, "delta");
    old.as_object_mut().unwrap().remove("chat_cursor");
    deliver(&mut d, &host, &[old]);
    assert!(unread(&d));
    d.engine.select(&Session::new("rachel"));
    d.until("plain selection on older Host", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"] == json!({"session":"rachel"}))
    });
    assert!(!unread(&d));
}

#[test]
fn an_event_for_the_final_reply_cannot_acknowledge_a_same_id_draft() {
    let host = Host::start_with("cursor-draft", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("initial row", |e| {
        e.conversation("rachel")
            .is_some_and(|c| c.rows().iter().any(|m| m.id == "r2" && m.revision == 2))
    });
    let mut final_notice = alert(1, 0, "r2");
    final_notice["chat_cursor_message_revision"] = json!(3);
    deliver(&mut d, &host, &[final_notice, alert(1, 0, "r2")]);
    assert!(unread(&d));
    d.engine.read_visible_chat("rachel");
    // Until the next step the row is a draft, including while the SSE
    // replay supplies the same id without a revision.
    host.control(
        "/__control/turns",
        json!({"session":"rachel","turns":[
            {"id":"r2","role":"assistant","text":"One file.","phase":"final","revision":3}
        ]}),
    );
    d.until("complete answer", |e| {
        e.conversation("rachel").is_some_and(|c| {
            c.rows()
                .iter()
                .any(|m| m.id == "r2" && m.revision == 3 && m.text == "One file.")
        })
    });
    assert!(host.requests("POST", "/chat-read").is_empty());
    host.control("/__control/chat-read-receipt", receipt(1));
    d.engine.read_visible_chat("rachel");
    d.until("receipt of the final revision", |e| {
        !e.roster().find("rachel").unwrap().unread
    });
    assert_eq!(host.requests("POST", "/chat-read").len(), 1);
}

#[test]
fn a_hidden_minimal_workspace_preserves_unread_and_an_early_click_sets_focus() {
    let host = Host::start_with("cursor-minimal", &["--chat-read-cursor"]);
    host.control("/__control/agent", json!({"session":"rachel","set":{
        "chat_cursor":cursor(1,0), "chat_cursor_message_id":"r2","chat_cursor_message_revision":2
    }}));
    let mut settings = clarp_core::settings::Settings::in_memory();
    clarp_core::prefs::set_text(&mut settings, "modulespreset", "minimal").unwrap();
    let mut d = Driver::with_settings(&host.base, settings);
    d.connect();
    d.until("restored cursor", |e| {
        e.roster().find("rachel").is_some_and(|r| r.unread)
    });
    assert!(!d.engine.notification_events_offered());
    assert!(host.requests("POST", "/select").is_empty());
    assert!(host.requests("POST", "/chat-read").is_empty());
    // Until pump() is called even a very fast reply is still queued.
    d.engine.reconnect();
    d.engine.select(&Session::new("mike"));
    d.until("early passive selection", |e| {
        e.connected() && !host.requests("POST", "/select").is_empty()
    });
    assert!(unread(&d));
    let selections = host.requests("POST", "/select");
    assert_eq!(selections.len(), 1);
    assert_eq!(
        selections[0]["body"],
        json!({"session":"mike","read":false})
    );
    host.control("/__control/event", receipt(1));
    d.until("read on another device", |e| {
        !e.roster().find("rachel").unwrap().unread
    });
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn a_notification_button_carries_the_original_owner_and_rejects_conflicting_focus() {
    let host = Host::start_with("cursor-button", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    let mut focus = receipt(1);
    focus["type"] = json!("agent-focus");
    focus["session"] = json!("mike");
    focus["agent_id"] = json!("a2");
    focus["server_id"] = json!("other");
    deliver(&mut d, &host, &[alert(1, 0, "r2"), focus]);
    assert!(!d.engine.roster().find("mike").unwrap().focused);
    d.engine
        .mark_notification_read("rachel", "fake-host-1", "replaced");
    d.engine.mark_notification_read("rachel", "fake-host-1", "");
    d.engine
        .mark_notification_read("rachel", "fake-host-2", "a1");
    host.control("/__control/chat-read-receipt", receipt(1));
    d.engine
        .mark_notification_read("rachel", "fake-host-1", "a1");
    d.until("matching explicit read", |e| {
        !e.roster().find("rachel").unwrap().unread
    });
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["body"],
        json!({"session":"rachel","if_agent_id":"a1"})
    );
}

#[test]
fn a_saved_popup_does_not_repeat_before_the_next_roster_and_a_new_position_still_alerts() {
    let host = Host::start_with("cursor-popup", &["--chat-read-cursor"]);
    let cache = std::env::temp_dir().join(format!("clarp-popup-cursor-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    let popups = |d: &Driver| {
        d.changes
            .iter()
            .filter(|c| matches!(c, Change::Notification(p) if p.session == "rachel"))
            .count()
    };
    let first = alert(1, 0, "r2");
    host.control(
        "/__control/agent",
        json!({"session":"rachel","set":{"chat_cursor":cursor(1,0)}}),
    );
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        d.until("roster before event", |e| {
            e.roster().find("rachel").is_some_and(|r| r.unread)
        });
        deliver(&mut d, &host, &[first.clone(), first.clone()]);
        assert_eq!(popups(&d), 1, "the snapshot cannot consume the first alert");
        assert!(unread(&d));
    }
    // Keep the Host at 1/0 for the entire restart. The popup is already
    // accounted for, independently of a remote device's eventual read.
    {
        let mut d = Driver::with_transcript_cache(&host.base, &cache);
        d.connect();
        deliver(&mut d, &host, std::slice::from_ref(&first));
        assert_eq!(
            popups(&d),
            0,
            "an unread replay must not alert a second time"
        );
        assert!(unread(&d));
        let mut newer = alert(2, 0, "r3");
        newer["notification_id"] = first["notification_id"].clone();
        deliver(&mut d, &host, &[newer.clone(), first, newer]);
        assert_eq!(popups(&d), 1, "the same legacy id can describe a new reply");
        deliver(&mut d, &host, &[receipt(2)]);
        assert!(!unread(&d));
    }
    std::fs::remove_dir_all(&cache).unwrap();
}

/// Driven by server-rs/tools/tests/unread_push_loopback.py inside its
/// disposable container. No address, account or token from the environment.
fn paired_driver(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> (Driver, String) {
    use std::path::Path;
    assert!(Path::new("/.dockerenv").exists());
    let interfaces: Vec<_> = std::fs::read_dir("/sys/class/net")
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(interfaces, [std::ffi::OsString::from("lo")]);
    let config = lines.next().unwrap().unwrap();
    let (port, token, session): (u16, String, String) = serde_json::from_str(&config).unwrap();
    let mut driver = Driver::with_config(clarp_engine::Config {
        base_url: format!("http://127.0.0.1:{port}"),
        token,
        settings: clarp_core::settings::Settings::in_memory(),
        workspace_store: None,
        keyring: false,
        transcript_cache: None,
        form_events: None,
    });
    driver.connect();
    (driver, session)
}

fn signal(stage: &str) {
    use std::io::Write;
    println!("\nLAB_DESKTOP {stage}");
    std::io::stdout().flush().unwrap();
}

/// The desktop checks its displayed end again on an engine refresh.
/// A loaded transcript can still be catching up on an empty delta.
/// A timer alone must never generate another read attempt.
fn visible_receipt(driver: &mut Driver, session: &str, what: &str, timeout: Duration) -> usize {
    let deadline = std::time::Instant::now() + timeout;
    let start = driver.changes.len();
    let mut views = 0;
    loop {
        assert_eq!(driver.engine.selected_session(), session);
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "timed out waiting for: {what}");
        views += 1;
        driver.engine.read_visible_chat(session);
        let before = driver.changes.len();
        driver.until_within(what, left, |_, changes| changes.len() > before);
        if !driver.engine.selected_chat_unread()
            && driver.changes[start..].iter().any(
                |change| matches!(change, Change::NotificationRead(chat, _, _) if chat == session),
            )
        {
            return views;
        }
    }
}

#[test]
fn a_renewed_host_probe_cannot_duplicate_a_visible_read_in_flight() {
    let host = Host::start_with("held-visible-receipt", &["--chat-read-cursor"]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("current reply", |e| {
        e.selected_session() == "rachel"
            && e.conversation("rachel")
                .is_some_and(|log| !log.loading() && log.index_of("r2").is_some())
    });
    deliver(&mut d, &host, &[alert(1, 0, "r2")]);
    let mut held = receipt(1);
    held["hold"] = json!(true);
    host.control("/__control/chat-read-receipt", held);
    d.engine.read_visible_chat("rachel");
    d.until("first guarded read reached the Host", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    host.control(
        "/__control/event",
        json!({"type":"server-version","version":"same-owner-probe"}),
    );
    d.until("same stream renewing capabilities", |e| {
        e.notification_check("rachel", "fake-host-1").is_some()
    });
    let id = d
        .engine
        .notification_check("rachel", "fake-host-1")
        .unwrap();
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("same Host, same contract", |e| {
        e.notification_check_finished("rachel", id)
    });
    assert!(d.engine.selected_chat_unread());
    d.engine.read_visible_chat("rachel");
    d.engine.read_visible_chat("rachel");
    d.changes.clear();
    host.control("/__control/release-chat-read", json!({}));
    d.until("original read confirmed", |e| !e.selected_chat_unread());
    deliver(&mut d, &host, &[receipt(1)]);
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(
        reads.len(),
        1,
        "unexpected read requests while renewing: {:?}",
        reads.iter().map(|entry| &entry["body"]).collect::<Vec<_>>()
    );
    assert_eq!(
        reads[0]["body"],
        json!({"session":"rachel","agent_id":"a1","if_latest":1})
    );
}

#[test]
fn reconnect_drops_the_previous_http_receipt_and_waits_for_a_visible_frame() {
    let host = Host::start_with("held-across-reconnect", &["--chat-read-cursor"]);
    // Keep the snapshot unread. The first receipt exists only on the old
    // HTTP connection and must not stand in for the new endpoint's state.
    host.control("/__control/agent", json!({"session":"rachel","set":{
        "chat_cursor":cursor(1,0), "chat_cursor_message_id":"r2","chat_cursor_message_revision":2
    }}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("loaded unread reply", |e| {
        e.selected_session() == "rachel"
            && e.selected_chat_unread()
            && e.conversation("rachel")
                .is_some_and(|log| !log.loading() && log.index_of("r2").is_some())
    });
    let mut held = receipt(1);
    held["hold"] = json!(true);
    host.control("/__control/chat-read-receipt", held);
    d.engine.read_visible_chat("rachel");
    d.until("first request sent", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    assert!(host.requests("RESPONSE", "/chat-read").is_empty());

    d.changes.clear();
    d.engine.reconnect();
    host.control("/__control/release-chat-read", json!({}));
    d.until_within(
        "original HTTP receipt and new connection",
        Duration::from_secs(15),
        |e, changes| {
            !host.requests("RESPONSE", "/chat-read").is_empty()
                && e.connected()
                && e.connection_state() == "live"
                && changes
                    .iter()
                    .any(|change| matches!(change, Change::ServerInfo))
        },
    );
    deliver(&mut d, &host, &[]);
    assert!(d.engine.selected_chat_unread());
    assert_eq!(host.requests("POST", "/chat-read").len(), 1);

    host.control("/__control/chat-read-receipt", receipt(1));
    visible_receipt(
        &mut d,
        "rachel",
        "newly displayed reply",
        Duration::from_secs(15),
    );
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 2);
    for read in reads {
        assert_eq!(
            read["body"],
            json!({"session":"rachel","agent_id":"a1","if_latest":1})
        );
    }
}

#[test]
fn an_empty_delta_wakes_the_displayed_tail_in_active_and_archived_chats() {
    empty_delta_for_visit(false);
}

#[test]
fn a_previous_visits_empty_delta_cannot_acknowledge_a_reopened_chat() {
    empty_delta_for_visit(true);
}

fn empty_delta_for_visit(reselect: bool) {
    use clarp_engine::ClickState;
    for archived in [false, true] {
        let host = Host::start_with(
            if archived {
                "held-archived-delta"
            } else {
                "held-delta"
            },
            &["--chat-read-cursor"],
        );
        host.control("/__control/roster-rows", json!({"active_only":true}));
        let mut d = Driver::new(&host.base);
        d.connect();
        d.engine.select(&Session::new("mike"));
        d.until("first transcript", |e| {
            e.conversation("mike")
                .is_some_and(|c| c.index_of("m2").is_some() && !c.loading())
        });
        d.engine.select(&Session::new("rachel"));
        d.until("other transcript", |e| {
            e.conversation("rachel")
                .is_some_and(|c| c.index_of("r2").is_some() && !c.loading())
        });
        let mut fields = json!({"chat_cursor":cursor(1,0),"chat_cursor_message_id":"m2"});
        if archived {
            fields["archived_at"] = json!(1700000000);
        }
        host.control("/__control/agent", json!({"session":"mike","set":fields}));
        if archived {
            d.until("hidden archive", |e| {
                e.archived_count() == 1 && e.roster().find("mike").is_none()
            });
            let mut lookup = d
                .engine
                .check_notification_click("mike", "fake-host-1", "a2", None);
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while matches!(
                lookup,
                ClickState::CheckingOwner(..) | ClickState::CheckingHost(_)
            ) {
                assert!(std::time::Instant::now() < deadline, "archive verification");
                d.settle(Duration::from_millis(5));
                lookup =
                    d.engine
                        .check_notification_click("mike", "fake-host-1", "a2", Some(lookup));
            }
            assert_eq!(lookup, ClickState::Ready);
        } else {
            d.until("active unread", |e| {
                e.roster().find("mike").is_some_and(|a| a.unread)
            });
        }
        let hold = "/__control/hold-notification-response";
        host.control(hold, json!({"path":"/log","session":"mike","once":true}));
        d.engine.select(&Session::new("mike"));
        d.until("catch-up response held", |_| {
            !host.requests("HELD", "/log").is_empty()
        });
        if reselect {
            // Reselect while the old visit's response is on the wire. Its
            // empty delta must not complete the catch-up for the new visit.
            d.engine.select(&Session::new("mike"));
            host.control(
                hold,
                json!({"path":"/log","session":"mike","once":true,"rearm":true}),
            );
            d.until("new visit's own delta held", |_| {
                host.requests("HELD", "/log").len() == 2
            });
        }
        assert!(d.engine.selected_chat_unread());
        assert!(
            d.engine
                .conversation("mike")
                .is_some_and(|c| !c.is_empty() && !c.loading())
        );
        d.engine.read_visible_chat("mike");
        deliver(&mut d, &host, &[]);
        assert!(
            host.requests("POST", "/chat-read").is_empty(),
            "cached rows alone cannot acknowledge the tail (archive={archived}, reselected={reselect})"
        );
        host.control(
            "/__control/chat-read-receipt",
            json!({
                "chat_cursor":cursor(1,1),"order_epoch":"test","read_through_ms":3,"read_through_seq":1
            }),
        );
        d.changes.clear();
        host.control(hold, json!({}));
        if archived {
            // No active row can change. The empty delta itself must
            // wake the window before the window sends anything.
            d.until_change(&Change::Roster);
            assert!(host.requests("POST", "/chat-read").is_empty());
        }
        let checks = visible_receipt(
            &mut d,
            "mike",
            "empty delta finished",
            Duration::from_secs(20),
        );
        assert!(archived || checks > 1);
        let reads = host.requests("POST", "/chat-read");
        assert_eq!(
            reads.len(),
            1,
            "archived={archived} checks={checks} read targets={:?}",
            reads.iter().map(|entry| &entry["body"]).collect::<Vec<_>>()
        );
        assert_eq!(
            reads[0]["body"],
            json!({"session":"mike","agent_id":"a2","if_latest":1})
        );
    }
}

#[test]
fn a_page_cut_short_during_stream_recovery_leaves_the_unread_tail_reachable() {
    let host = Host::start_with("older-page-stream-recovery", &["--chat-read-cursor"]);
    let rows: Vec<_> = (0..120)
        .map(|i| {
            json!({
                "id": format!("page-{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "text": format!("turn {i}")
            })
        })
        .collect();
    host.control("/__control/turns", json!({"session":"rachel","turns":rows}));
    host.control("/__control/agent", json!({
        "session":"rachel", "set":{"chat_cursor":cursor(1,0),"chat_cursor_message_id":"page-119"}
    }));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("unread end with earlier pages", |e| {
        e.selected_chat_unread()
            && !e.log_waiting("rachel")
            && e.conversation("rachel")
                .is_some_and(|c| c.has_more() && c.index_of("page-119").is_some())
    });
    assert!(!d.engine.viewport_streaming());
    let hold = "/__control/hold-notification-response";
    host.control(
        hold,
        json!({"path":"/log","session":"rachel","once":true,"truncate":true}),
    );
    d.engine.load_older(&Session::new("rachel"));
    d.until("older page held", |_| {
        !host.requests("HELD", "/log").is_empty()
    });
    let last_query = || {
        host.requests("GET", "/log")
            .into_iter()
            .rev()
            .find(|entry| entry["query"]["session"] == "rachel")
            .unwrap()["query"]
            .clone()
    };
    assert_eq!(last_query()["before"], "page-20");
    let revision = d
        .engine
        .conversation("rachel")
        .unwrap()
        .latest_revision()
        .to_string();
    host.control("/__control/outage", json!({"seconds":0}));
    d.until("only the stream reconnected", |e| {
        e.connected() && e.outage_catching_up()
    });
    host.control(
        hold,
        json!({"path":"/log","session":"rachel","once":true,"rearm":true}),
    );
    d.until("reconnect delta held", |_| {
        host.requests("HELD", "/log").len() == 2
    });
    assert_eq!(host.requests("TRUNCATED", "/log")[0]["status"], 200);
    assert_eq!(last_query()["after_revision"], revision);
    assert!(d.engine.outage_catching_up() && unread(&d));
    host.control(hold, json!({}));
    d.until("caught up without another change", |e| {
        !e.outage_active() && e.connection_state() == "live" && !e.log_waiting("rachel")
    });
    assert!(unread(&d) && host.requests("POST", "/chat-read").is_empty());
    host.control("/__control/chat-read-receipt", receipt(1));
    visible_receipt(
        &mut d,
        "rachel",
        "scroll back to the end",
        Duration::from_secs(20),
    );
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["body"],
        json!({"session":"rachel","agent_id":"a1","if_latest":1})
    );
}

#[test]
#[ignore = "requires the networkless three-client fixture"]
fn paired_desktop_against_fixture() {
    use std::io::BufRead;
    let mut lines = std::io::stdin().lock().lines();
    let (mut driver, session) = paired_driver(&mut lines);
    let is_unread = |e: &clarp_engine::Engine| e.roster().find(&session).unwrap().unread;
    driver.until("first notice restored from the snapshot", is_unread);
    signal("snapshot");
    assert_eq!(lines.next().unwrap().unwrap(), "open");
    driver.changes.clear();
    driver.engine.select(&Session::new(&session));
    driver.until_within(
        "selection and initial transcript",
        Duration::from_secs(40),
        |e, _| {
            is_unread(e)
                && e.conversation(&session)
                    .is_some_and(|c| !c.loading() && !c.is_empty())
        },
    );
    signal("loaded");
    assert_eq!(lines.next().unwrap().unwrap(), "show");
    visible_receipt(
        &mut driver,
        &session,
        "first displayed tail",
        Duration::from_secs(40),
    );
    assert!(!is_unread(&driver.engine));
    signal("opened");
    let next_row = lines.next().unwrap().unwrap();
    driver.until_within(
        "scrolled-up new reply and transcript",
        Duration::from_secs(40),
        |e, _| {
            is_unread(e)
                && e.conversation(&session)
                    .is_some_and(|c| !c.loading() && c.index_of(&next_row).is_some())
        },
    );
    signal("scrolled-up");
    assert_eq!(lines.next().unwrap().unwrap(), "follow");
    visible_receipt(
        &mut driver,
        &session,
        "receipt for the loaded tail",
        Duration::from_secs(20),
    );
    assert!(!is_unread(&driver.engine));
    signal("read");
}

/// Open the unlisted archive with a real Host and check the conditional
/// read against the phone's independently observed message ID.
#[test]
#[ignore = "requires the networkless archived notification fixture"]
fn paired_archive_against_fixture() {
    use clarp_engine::ClickState;
    use std::io::BufRead;
    let mut lines = std::io::stdin().lock().lines();
    let (mut driver, anchor) = paired_driver(&mut lines);
    let targets: Vec<(String, String, String, String)> =
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(targets.len(), 4);
    driver.engine.select(&Session::new(&anchor));
    driver.until("active list and archived count", |e| {
        e.snapshot_without_archived()
            && !e.server_id().is_empty()
            && e.archived_count() == targets.len()
            && *e.selected_session() == anchor
    });
    let host = driver.engine.server_id().to_owned();
    let verify = |driver: &mut Driver, session: &str, agent: &str| {
        let mut state = driver
            .engine
            .check_notification_click(session, &host, agent, None);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while matches!(
            state,
            ClickState::CheckingHost(_) | ClickState::CheckingOwner(..)
        ) {
            assert!(std::time::Instant::now() < deadline, "owner check stalled");
            driver.settle(Duration::from_millis(5));
            state = driver
                .engine
                .check_notification_click(session, &host, agent, Some(state));
        }
        state
    };
    for (i, (session, agent, conversation, message)) in targets.iter().enumerate() {
        assert!(driver.engine.roster().find(session).is_none());
        assert!(driver.engine.archived().find(session).is_none());
        assert_eq!(
            verify(&mut driver, session, "obsolete-owner"),
            ClickState::Rejected
        );
        assert_eq!(verify(&mut driver, session, agent), ClickState::Ready);
        driver.engine.select(&Session::new(session));
        driver.until_within(
            "matching archived transcript",
            Duration::from_secs(40),
            |e, _| {
                e.selected_session() == session
                    && e.selected_chat_unread()
                    && e.transcript_identity(session)
                        == Some((host.as_str(), agent.as_str(), conversation.as_str()))
                    && e.conversation(session)
                        .is_some_and(|c| !c.loading() && c.index_of(message).is_some())
            },
        );
        signal(&format!("archive-loaded-{i}"));
        assert_eq!(lines.next().unwrap().unwrap(), "show");
        driver.changes.clear();
        visible_receipt(
            &mut driver,
            session,
            "archived end receipt",
            Duration::from_secs(40),
        );
        driver.engine.select(&Session::new(&anchor));
        signal(&format!("archive-read-{i}"));
        assert_eq!(lines.next().unwrap().unwrap(), "continue");
    }
    let (session, old, _, _) = targets.last().unwrap();
    driver.until("the same name now means a different chat", |e| {
        e.roster()
            .find(session)
            .is_some_and(|a| a.agent_id != *old && a.unread)
    });
    assert_eq!(verify(&mut driver, session, old), ClickState::Rejected);
    assert_eq!(*driver.engine.selected_session(), anchor);
    assert!(driver.engine.roster().find(session).unwrap().unread);
    signal("old-owner-rejected");
}
