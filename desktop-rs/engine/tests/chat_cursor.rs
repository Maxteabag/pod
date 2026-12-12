//! The normal engine receives SSE while a conditional read receipt is held.
//! The fixture's roster can then replay an older chat across two engine starts.
mod common;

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
    d.engine.select("mike");
    d.until("passive focus", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"] == json!({"session":"mike","read":false}))
    });
    let mut old = alert(1, 0, "legacy");
    old.as_object_mut().unwrap().remove("chat_cursor");
    deliver(&mut d, &host, &[old.clone()]);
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
    d.engine.select("mike");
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
    d.engine.select("rachel");
    d.until("plain selection on older Host", |_| {
        host.requests("POST", "/select")
            .iter()
            .any(|r| r["body"] == json!({"session":"rachel"}))
    });
    assert!(!unread(&d));
}

/// Driven by server-rs/tools/tests/unread_push_loopback.py inside its
/// disposable container. No address, account or token from the environment.
#[test]
#[ignore = "requires the networkless three-client fixture"]
fn paired_desktop_against_fixture() {
    use std::io::{BufRead, Write};
    use std::path::Path;
    assert!(Path::new("/.dockerenv").exists());
    let interfaces: Vec<_> = std::fs::read_dir("/sys/class/net")
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(interfaces, [std::ffi::OsString::from("lo")]);
    let input = std::io::stdin();
    let mut lines = input.lock().lines();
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
    let signal = |stage: &str| {
        println!("\nLAB_DESKTOP {stage}");
        std::io::stdout().flush().unwrap();
    };
    driver.connect();
    let is_unread = |e: &clarp_engine::Engine| e.roster().find(&session).unwrap().unread;
    driver.until("first notice restored from the snapshot", is_unread);
    signal("snapshot");
    assert_eq!(lines.next().unwrap().unwrap(), "open");
    driver.changes.clear();
    driver.engine.select(&session);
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
    driver.engine.read_visible_chat(&session);
    driver.until_within("first displayed tail", Duration::from_secs(40), |e, changes| {
        !is_unread(e)
            && changes.iter().any(|change| matches!(change, Change::NotificationRead(chat, _, _) if chat == &session))
    });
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
    driver.engine.read_visible_chat(&session);
    driver.until("receipt for the loaded tail", |e| !is_unread(e));
    signal("read");
}
