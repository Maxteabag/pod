//! Drive real draft, send, reconnect, poll and confirmation behavior.
mod common;

use clarp_core::host_mode::HostMode;
use clarp_core::org_client::{OrgConfig, ProvisionedManagedHost};
use clarp_core::settings::Settings;
use common::{Driver, Host};

#[test]
fn cold_workspace_sends_wait_for_confirmation_across_connection_start() {
    let edge = Host::start_fixture("edge", "fake_workspace_edge.py", &[]);
    let host = Host::start("edge-target");
    let config = OrgConfig {
        base_url: edge.base.clone(),
        user_id: "member".into(),
        device_id: "device".into(),
        access_token: "org-user".into(),
        ..Default::default()
    };
    let mut settings = Settings::in_memory();
    config.save(&mut settings);
    clarp_core::hosts::remember_with_mode(&mut settings, &host.base, "Mine", "managed", "Team");
    let mut d = Driver::with_settings(&host.base, settings);
    d.engine.bind_workspace(
        &ProvisionedManagedHost {
            host_id: "host-id".into(),
            host_url: host.base.clone(),
            host_mode: HostMode::Managed,
            intent_buffered_wake: true,
            ..Default::default()
        },
        &config,
    );

    for draft in ["h", "he", "hello"] {
        d.engine.set_draft("rachel", draft);
    }
    let intent = "/v1/hosts/me/wake-intent";
    let sends = "/v1/hosts/me/buffered-sends";
    d.until("intent before Send", |_| {
        edge.requests("POST", intent).len() == 1
    });
    d.engine.send_to("rachel", "one", false);
    d.engine.send_to("rachel", "two", false);
    d.until("both buffered during boot", |e| {
        e.conversation("rachel").is_some_and(|c| {
            c.rows()
                .iter()
                .filter(|r| r.pending && r.send_state == "dispatched")
                .count()
                == 2
        })
    });
    let posts = edge.requests("POST", sends);
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["body"]["text"], "one");
    assert_eq!(posts[1]["body"]["text"], "two");
    assert_ne!(
        posts[0]["body"]["client_msg_id"],
        posts[1]["body"]["client_msg_id"]
    );
    assert!(d.engine.sending());

    d.engine.start();
    d.until("stream live before Host receipt", |e| {
        e.connection_state() == "live"
    });
    assert!(d.engine.sending());
    assert!(host.requests("POST", "/send").is_empty());
    std::fs::write(edge.dir.join("ready"), b"").unwrap();
    d.until("both Host confirmations", |e| {
        !e.sending()
            && e.conversation("rachel").is_some_and(|c| {
                c.rows()
                    .iter()
                    .filter(|r| !r.pending && r.send_state == "edge_delivered")
                    .count()
                    == 2
            })
    });
    assert_eq!(edge.requests("POST", intent).len(), 1);
    d.engine.send_to("rachel", "live", false);
    d.until("direct live send", |e| {
        !e.sending() && host.requests("POST", "/send").len() == 1
    });
    assert_eq!(edge.requests("POST", sends).len(), 2);
    assert_eq!(host.requests("POST", "/send")[0]["body"]["text"], "live");
}
