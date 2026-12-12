//! Same-ID artifacts from two separately authenticated simulated Hosts.
mod common;

use clarp_core::{all_hosts, hosts, settings::Settings};
use clarp_engine::NativeCommand;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

const PEER_TOKEN: &str = "cld_probe_paired_device";
const DETAIL: &str = "/artifacts/native-health";
const DISCARD: &str = "/artifacts/native-health/discard";

#[test]
fn native_ui_same_id_on_two_hosts_keeps_reads_events_and_commands_on_the_publisher() {
    // The test harness already has threads. Supply the isolated credential
    // to a child test process without mutating their shared environment.
    if std::env::var_os("POD_NATIVE_UI_PEER_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_ui_same_id_on_two_hosts_keeps_reads_events_and_commands_on_the_publisher",
            ])
            .env("POD_NATIVE_UI_PEER_CHILD", "1")
            .env("CLARP_PEER_TOKEN", PEER_TOKEN)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert_eq!(std::env::var("CLARP_PEER_TOKEN").unwrap(), PEER_TOKEN);
    let primary = Host::start("native-ui-primary");
    let peer = Host::start_with("native-ui-peer", &["--peer"]);
    for (host, session) in [(&primary, "rachel"), (&peer, "nova")] {
        host.control(
            "/__control/artifact-chat",
            json!({"session":session,"types":["native_ui"]}),
        );
    }
    let mut settings = Settings::in_memory();
    hosts::remember(&mut settings, &peer.base, "Peer");
    settings.set(all_hosts::SETTING, true);
    let mut d = Driver::with_settings(&primary.base, settings);
    d.connect();
    d.until("both Hosts list the same id", |e| {
        e.update_artifacts()
            .iter()
            .filter(|a| a["artifact_id"] == "native-health")
            .count()
            == 2
    });
    let card = |session: &str, driver: &Driver| {
        driver
            .engine
            .library_artifact("native-health", session)
            .unwrap()
            .clone()
    };
    d.engine.open_native_canvas(&card("@fake-host-2/nova", &d));
    d.until("peer read", |e| {
        e.native_canvas()
            .is_some_and(|c| c.org_connected && !c.loading())
    });
    let peer_scope = d.engine.native_canvas().unwrap().scope.clone();
    assert_eq!(
        d.engine.native_session("nova").as_deref(),
        Some("@fake-host-2/nova")
    );
    assert_eq!(d.engine.native_session("@fake-host-1/rachel"), None);
    assert!(primary.requests("GET", "/artifact-types").is_empty());
    assert_eq!(peer.requests("GET", "/artifact-types").len(), 1);
    assert!(
        peer.requests("POST", "/artifacts/native-health/action")
            .is_empty()
    );

    primary.control(
        "/__control/native-ui",
        json!({"revision":31,"event":"artifact-updated"}),
    );
    peer.control(
        "/__control/native-ui",
        json!({"revision":7,"event":"artifact_updated"}),
    );
    d.until("both streams delivered", |e| {
        e.native_canvas()
            .and_then(|c| c.artifact.as_ref())
            .is_some_and(|a| a.revision == 7)
            && e.artifacts_for_session("rachel")
                .iter()
                .any(|a| a["revision"] == 31)
    });
    assert!(
        primary
            .requests("GET", DETAIL)
            .iter()
            .any(|r| r["query"]["representation"] == "flat-v1"
                && r["authorization"] == "Bearer probe-token"),
        "the primary's event fetched the primary item even while a peer owns the same ID"
    );
    assert!(
        peer.requests("GET", DETAIL)
            .iter()
            .all(|r| r["query"]["representation"].is_null()
                && r["authorization"] == format!("Bearer {PEER_TOKEN}"))
    );
    d.engine.native_command(NativeCommand::Action {
        id: "probe".into(),
        payload: json!({"node":2}),
    });
    d.until("action receipt", |e| {
        e.native_canvas()
            .is_some_and(|c| c.message == "Probe sent" && !c.loading())
    });
    assert!(
        primary
            .requests("POST", "/artifacts/native-health/action")
            .is_empty()
    );
    let posts = peer.requests("POST", "/artifacts/native-health/action");
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["authorization"], format!("Bearer {PEER_TOKEN}"));
    assert_eq!(
        posts[0]["body"],
        json!({"action":"probe","payload":{"node":2},"expected_revision":7})
    );
    d.engine.open_native_canvas(&card("rachel", &d));
    d.until("primary read", |e| {
        e.native_canvas()
            .is_some_and(|c| c.org_connected && !c.loading())
    });
    let c = d.engine.native_canvas().unwrap();
    assert_ne!(peer_scope, c.scope);
    assert_eq!(c.artifact.as_ref().unwrap().revision, 31);
    assert_eq!(d.engine.native_session("rachel").as_deref(), Some("rachel"));
    assert!(c.message.is_empty());
    assert_eq!(primary.requests("GET", "/artifact-types").len(), 1);

    // A peer's discard must leave the primary canvas and card alone.
    let remote = "@fake-host-2/nova";
    let stamp = card(remote, &d)["updated_at"].as_i64().unwrap();
    d.engine
        .discard_library_artifact(remote, "native-health", stamp);
    assert!(d.engine.library_discard_pending(remote, "native-health"));
    assert!(!d.engine.library_discard_pending("rachel", "native-health"));
    assert!(
        d.engine
            .library_artifact_status("rachel", "native-health")
            .is_empty()
    );
    d.until("peer alone removed", |e| {
        e.library_artifact("native-health", remote).is_none()
            && !e.library_discard_pending(remote, "native-health")
    });
    assert_eq!(d.engine.native_canvas().unwrap().session, "rachel");
    assert_eq!(card("rachel", &d)["revision"], 31);
    assert!(primary.requests("POST", DISCARD).is_empty());
    let deletes = peer.requests("POST", DISCARD);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0]["authorization"], format!("Bearer {PEER_TOKEN}"));
    assert_eq!(deletes[0]["body"], json!({"expected_updated_at":stamp}));
}

#[test]
fn native_ui_detail_404_retires_a_generic_item_already_read_on_the_host() {
    let host = Host::start("native-ui-reordered");
    host.control(
        "/__control/artifact-chat",
        json!({"session":"rachel","types":["native_ui"]}),
    );
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("initial feed", |e| {
        e.library_artifact("native-health", "rachel").is_some() && !e.updates_loading()
    });
    let row = d
        .engine
        .library_artifact("native-health", "rachel")
        .unwrap()
        .clone();
    host.control("/__control/native-hold", json!({"kind":"item","hold":true}));
    host.control(
        "/__control/native-ui",
        json!({"revision":2,"event":"artifact-updated"}),
    );
    d.until("old item snapshot held", |_| {
        !host.requests("HELD", DETAIL).is_empty()
    });
    d.engine.open_native_canvas(&row);
    d.until("canvas read past the held item", |e| {
        e.native_canvas()
            .is_some_and(|c| !c.loading() && c.artifact.as_ref().is_some_and(|a| a.revision == 2))
    });
    host.control("/__control/stream", json!({"seed":[]}));
    host.control(
        "/__control/event",
        json!({"type":"artifact-updated","artifact_id":"native-health"}),
    );
    d.until("detail 404 removed canvas and card", |e| {
        e.native_canvas().is_none() && e.artifact_by_id("native-health").is_none()
    });
    let replies = host.requests("RESPONSE", DETAIL);
    assert!(replies.iter().any(|r| r["status"] == 404));
    host.control(
        "/__control/native-hold",
        json!({"kind":"item","hold":false}),
    );
    d.until("delayed 200 returned", |_| {
        host.requests("RESPONSE", DETAIL)
            .iter()
            .skip(replies.len())
            .any(|r| r["status"] == 200)
    });
    d.settle(Duration::from_millis(200));
    assert!(d.engine.native_canvas().is_none());
    assert!(d.engine.artifact_by_id("native-health").is_none());
}

#[test]
fn native_ui_lost_publication_discard_is_read_back_after_reconnect_without_a_second_post() {
    let host = Host::start("native-ui-lost-discard");
    host.control("/__control/stream", json!({"seed":[]}));
    host.control(
        "/__control/gallery",
        json!({"artifacts":[{
            "session":"rachel","agent_id":"a1","artifact_id":"native-health","type":"native_ui",
            "created_at":4,"updated_at":6,"schema":"pod_ui_v1","revision":1,
            "spec":{"blocks":[{"body":"Only in Publications"}]}
        }]}),
    );
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_publications("rachel");
    assert!(d.engine.publications_state("rachel").loading);
    d.engine.reconnect();
    d.until("interrupted publication pages reloaded", |e| {
        e.connection_state() == "live" && !e.publications("rachel").is_empty()
    });
    assert!(
        d.engine
            .library_artifact("native-health", "rachel")
            .is_none()
    );
    let stamp = d.engine.publications("rachel")[0].updated_at;
    assert_eq!(stamp, 6);
    host.control(
        "/__control/native-hold",
        json!({"kind":"discard","hold":true}),
    );
    d.engine.discard_library_artifact("rachel", "native-health", stamp);
    d.until("discard committed with receipt held", |_| {
        !host.requests("HELD", DISCARD).is_empty()
    });
    assert!(d.engine.library_discard_pending("rachel", "native-health"));
    d.engine.reconnect();
    d.until("verified missing by GET", |e| {
        e.connection_state() == "live"
            && e.publications_state("rachel").known
            && e.publications("rachel").is_empty()
            && !e.library_discard_pending("rachel", "native-health")
            && !e.updates_loading()
            && host
                .requests("RESPONSE", DETAIL)
                .iter()
                .any(|r| r["status"] == 404)
    });
    host.control(
        "/__control/native-hold",
        json!({"kind":"discard","hold":false}),
    );
    d.settle(Duration::from_millis(200));
    assert_eq!(host.requests("POST", DISCARD).len(), 1);
    assert!(
        d.engine
            .library_artifact_status("rachel", "native-health")
            .is_empty()
    );
    assert!(d.engine.artifact_by_id("native-health").is_none());
}
