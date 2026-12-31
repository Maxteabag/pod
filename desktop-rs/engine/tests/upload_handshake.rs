//! HTTP can reach an older or newer Host process than the first event stream.
//! Keep cursor support unchanged so no legacy negotiation can hide the gap.
mod common;

use clarp_core::chat_key::Session;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

const PATH: &str = "/upload-image/rachel/u-0123456789abcdef01234567-desktop.png";

fn before_stream(name: &str, previews: bool) -> (Driver, Host) {
    let host = Host::start_fixture(name, "upload_host.py", &["--chat-read-cursor"]);
    host.control("/__control/hold-events", json!({"hold":true}));
    host.control("/__control/upload-preview", json!({"on":previews}));
    let mut d = Driver::new(&host.base);
    d.engine.start();
    d.until("cursor Host before first stream", |e| {
        !e.connected()
            && e.roster().find("rachel").is_some()
            && e.notification_settings().is_some()
            && !host.requests("GET", "/events").is_empty()
    });
    assert_eq!(host.requests("GET", "/server-info").len(), 1);
    (d, host)
}

fn live(d: &mut Driver, host: &Host) {
    host.control("/__control/hold-events", json!({"hold":false}));
    d.until("first successful event stream", |e| e.connected());
    d.until_within(
        "first live capabilities, with cursors still enabled",
        Duration::from_secs(4),
        |_, _| host.requests("GET", "/server-info").len() >= 2,
    );
}

fn no_preview(d: &mut Driver, host: &Host) {
    assert!(!d.engine.upload_image_supported("rachel"));
    assert!(
        d.engine
            .fetch_inline_picture("rachel", &host.base, PATH)
            .is_none()
    );
    assert!(
        d.engine
            .fetch_transcript_image("rachel", &host.base, PATH)
            .is_none()
    );
    assert!(host.requests("GET", PATH).is_empty());
}

#[test]
fn initial_offer_cannot_dispatch_before_the_stream_or_survive_a_downgrade() {
    let (mut d, host) = before_stream("upload-downgrade", true);
    host.control("/__control/upload-preview", json!({"on":false}));
    no_preview(&mut d, &host);
    live(&mut d, &host);
    d.until("live Host confirmed no upload route", |e| {
        e.upload_image_offer("rachel") == Some(false)
    });
    no_preview(&mut d, &host);
    assert_eq!(host.requests("GET", "/server-info").len(), 2);
}

#[test]
fn upgrade_does_not_block_cursor_focus_or_reload_notification_settings() {
    let (mut d, host) = before_stream("upload-upgrade", false);
    host.control("/__control/upload-preview", json!({"on":true}));
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    live(&mut d, &host);
    no_preview(&mut d, &host);
    d.engine.select(&Session::new("mike"));
    d.until("explicit focus while the media probe is held", |_| {
        !host.requests("POST", "/select").is_empty()
    });
    assert_eq!(
        host.requests("POST", "/select")[0]["body"],
        json!({"session":"mike","read":false})
    );
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("first live response enables images", |e| {
        e.upload_image_supported("rachel")
    });
    assert!(
        d.engine
            .fetch_inline_picture("rachel", &host.base, PATH)
            .is_some()
    );
    d.until("one image request", |_| {
        !host.requests("GET", PATH).is_empty()
    });
    assert_eq!(host.requests("GET", PATH).len(), 1);
    assert_eq!(host.requests("GET", "/server-info").len(), 2);
    assert_eq!(host.requests("GET", "/notification-settings").len(), 1);
    assert_eq!(host.requests("POST", "/select").len(), 1);
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn failed_confirmation_stays_closed_until_a_retry_succeeds() {
    let (mut d, host) = before_stream("upload-retry", true);
    host.control(
        "/__control/fail",
        json!({"path":"/server-info","status":503,"count":1}),
    );
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    live(&mut d, &host);
    d.until("the retry has started", |_| {
        host.requests("GET", "/server-info").len() == 3
    });
    no_preview(&mut d, &host);
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("retry on the same stream", |e| {
        e.upload_image_supported("rachel")
    });
    assert_eq!(host.requests("GET", "/server-info").len(), 3);
    assert_eq!(host.requests("GET", "/events").len(), 1);
}

#[test]
fn a_different_live_owner_cannot_grant_a_preview() {
    let (mut d, host) = before_stream("upload-owner", false);
    host.control("/__control/upload-preview", json!({"on":true}));
    host.control(
        "/__control/server-id",
        json!({"server_id":"different-host"}),
    );
    live(&mut d, &host);
    d.until("Host replacement reported", |e| {
        e.error().contains("different computer")
    });
    no_preview(&mut d, &host);
}

#[test]
fn a_captured_media_reply_cannot_confirm_a_new_generation() {
    let (mut d, host) = before_stream("upload-overlap", true);
    host.control("/__control/capture-offer", json!({"hold":true}));
    live(&mut d, &host);
    d.until("old offer captured", |_| {
        host.requests("CAPTURED", "/server-info").len() == 1
    });
    host.control("/__control/upload-preview", json!({"on":false}));
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    host.control(
        "/__control/event",
        json!({"type":"server-version","version":"9.9.10"}),
    );
    d.until("a full recheck supersedes the media request", |e| {
        e.notification_check("rachel", "fake-host-1").is_some()
    });
    let next = d
        .engine
        .notification_check("rachel", "fake-host-1")
        .unwrap();
    host.control("/__control/capture-offer", json!({"hold":false}));
    d.until("old reply returned during the new check", |e| {
        !host.requests("RELEASED", "/server-info").is_empty()
            && (host.requests("GET", "/server-info").len() >= 3
                || e.notification_check_finished("rachel", next))
    });
    assert_eq!(
        d.engine.upload_image_offer("rachel"),
        None,
        "the old offer must not authorize a request during the new handshake"
    );
    assert_eq!(host.requests("GET", "/server-info").len(), 3);
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("confirmed the new response", |e| {
        e.notification_check_finished("rachel", next)
    });
    assert_eq!(d.engine.upload_image_offer("rachel"), Some(false));
    no_preview(&mut d, &host);
}

#[test]
fn media_confirmation_leaves_a_valid_visible_read_on_its_cursor_path() {
    let (mut d, host) = before_stream("upload-visible", false);
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    live(&mut d, &host);
    d.until("visible Rachel transcript", |e| {
        e.selected_session() == "rachel"
            && e.conversation("rachel")
                .is_some_and(|c| c.index_of("r2").is_some())
    });
    host.control("/__control/event",json!({"type":"user-notification","session":"rachel",
        "agent_id":"a1","event":"reply","notification_id":"live-image-read","source_message_id":"r2",
        "order_epoch":"before","event_at_ms":1000,"event_seq":1,"unread":true,"badge":true,"alert":true,
        "chat_cursor":{"latest":1,"read_through":0}}));
    d.until("cursor signal", |e| {
        e.roster().find("rachel").is_some_and(|r| r.unread)
    });
    host.control(
        "/__control/chat-read-receipt",
        json!({
            "chat_cursor":{"latest":1,"read_through":1},
            "order_epoch":"live-image","read_through_ms":2000,"read_through_seq":1
        }),
    );
    d.engine.read_visible_chat("rachel");
    d.engine.read_visible_chat("rachel");
    d.until(
        "the visible read clears unread while the media probe is held",
        |e| {
            e.roster().find("rachel").is_some_and(|r| !r.unread)
                && !host.requests("POST", "/chat-read").is_empty()
        },
    );
    assert_eq!(d.engine.upload_image_offer("rachel"), None);
    no_preview(&mut d, &host);
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("confirmed no uploads", |e| {
        e.upload_image_offer("rachel") == Some(false)
    });
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["body"],
        json!({"session":"rachel","agent_id":"a1","if_latest":1})
    );
    assert!(host.requests("POST", "/select").is_empty());
}

#[test]
fn a_legacy_host_uses_its_existing_live_check_for_uploads() {
    let host = Host::start_fixture("upload-legacy-shared", "upload_host.py", &[]);
    host.control("/__control/upload-preview", json!({"on":true}));
    let mut d = Driver::new(&host.base);
    d.engine.start();
    d.until("legacy offer confirmed", |e| {
        e.upload_image_supported("rachel")
    });
    assert_eq!(host.requests("GET", "/server-info").len(), 2);
}

#[test]
fn a_silent_confirmation_is_retried_on_the_same_stream() {
    // Scope the short request deadline to this driver alone. The parallel
    // tests intentionally hold their server-info requests for other reasons.
    if std::env::var_os("POD_UPLOAD_TIMEOUT_CHILD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_silent_confirmation_is_retried_on_the_same_stream",
            ])
            .env("POD_UPLOAD_TIMEOUT_CHILD", "1")
            .env("CLARP_SNAPSHOT_TIMEOUT_MS", "1500")
            .status()
            .unwrap();
        assert!(child.success());
        return;
    }
    let (mut d, host) = before_stream("upload-silent", false);
    host.control("/__control/capture-offer", json!({"hold":true}));
    live(&mut d, &host);
    d.until("silent response captured", |_| {
        !host.requests("CAPTURED", "/server-info").is_empty()
    });
    host.control("/__control/upload-preview", json!({"on":true}));
    d.until("fresh read after the stalled response", |e| {
        e.upload_image_supported("rachel")
    });
    assert!(host.requests("RELEASED", "/server-info").is_empty());
    assert_eq!(host.requests("GET", "/server-info").len(), 3);
    assert_eq!(host.requests("GET", "/events").len(), 1);
    host.control("/__control/capture-offer", json!({"hold":false}));
}
