//! HTTP can reach an older or newer Host process than the first event stream.
//! Keep cursor support unchanged so no legacy negotiation can hide the gap.
mod common;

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
    d.engine.select("mike");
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
    live(&mut d, &host);
    no_preview(&mut d, &host);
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
        e.error().contains("different Host")
    });
    no_preview(&mut d, &host);
}
