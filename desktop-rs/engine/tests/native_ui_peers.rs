//! Same-ID artifacts from two separately authenticated simulated Hosts.
mod common;

use clarp_core::{all_hosts, hosts, settings::Settings};
use clarp_engine::NativeCommand;
use common::{Driver, Host};
use serde_json::json;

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
            .env("CLARP_PEER_TOKEN", "probe-token")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert_eq!(std::env::var("CLARP_PEER_TOKEN").unwrap(), "probe-token");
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
            .artifacts_for_session(session)
            .into_iter()
            .find(|a| a["artifact_id"] == "native-health")
            .unwrap()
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
}
