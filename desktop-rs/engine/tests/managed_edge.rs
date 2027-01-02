//! Drive real draft, send, reconnect, poll and confirmation behavior.
mod common;

use clarp_core::chat_key::{ChatKey, Session};
use clarp_core::host_down::Reason;
use clarp_core::host_mode::HostMode;
use clarp_core::org_client::{
    OrgAuthSession, OrgConnection, OrgConnections, OrgUserProfile, ProvisionedManagedHost,
};
use clarp_core::settings::Settings;
use common::{Driver, Host};

const INTENT: &str = "/v1/hosts/me/wake-intent";
const SENDS: &str = "/v1/hosts/me/buffered-sends";

fn assigned(host: &Host) -> ProvisionedManagedHost {
    ProvisionedManagedHost {
        host_id: "host-id".into(),
        host_url: host.base.clone(),
        host_mode: HostMode::Managed,
        intent_buffered_wake: true,
        ..Default::default()
    }
}

fn session(user: &str) -> OrgAuthSession {
    OrgAuthSession {
        user: OrgUserProfile { id: user.into(), role: "member".into(), ..Default::default() },
        device_id: format!("device-{user}"),
        access_token: "org-user".into(),
        refresh_token: String::new(),
    }
}

/// Both servers take the same token, so a request that went to the wrong one
/// would stand in its log.
#[test]
fn a_computer_stays_with_its_organization_whichever_is_on_screen() {
    let alpha = Host::start_fixture("edge-alpha", "fake_workspace_edge.py", &[]);
    let beta = Host::start_fixture("edge-beta", "fake_workspace_edge.py", &[]);
    let host = Host::start("edge-two-organizations");
    let mut settings = Settings::in_memory();
    let mut orgs = OrgConnections::default();
    orgs.sign_in(&alpha.base, "org-alpha", "Alpha", &session("alice"), &mut settings);
    let first = orgs.active.clone();
    orgs.sign_in(&beta.base, "org-beta", "Beta", &session("bob"), &mut settings);
    let second = orgs.active.clone();
    clarp_core::hosts::remember_with_mode(&mut settings, &host.base, "Mine", "managed", "Alpha");
    let mut d = Driver::with_settings(&host.base, settings);
    d.engine.set_edge_session(&first);
    d.engine.set_edge_session(&second);
    d.engine.bind_workspace(&assigned(&host), &first);

    d.engine.set_draft(&ChatKey::Agent(Session::new("rachel")), "h");
    d.until("woken by its own organization", |_| alpha.requests("POST", INTENT).len() == 1);
    d.engine.send_to(&Session::new("rachel"), "one", false);
    d.until("kept by its own organization", |_| alpha.requests("POST", SENDS).len() == 1);

    // Leaving the other organization is nothing to this computer.
    d.engine.end_edge_session(&second);
    assert!(d.engine.can_buffer_chat("rachel", Reason::HostAsleep));
    d.engine.end_edge_session(&first);
    assert!(!d.engine.can_buffer_chat("rachel", Reason::HostAsleep));
    assert!(beta.log().is_empty(), "{:?}", beta.log());
}

/// What the organization keeps for a computer that is asleep has no place for
/// whose doing it is, so an agent's message is not among it.
#[test]
fn an_agents_message_waits_for_the_computer_itself() {
    let edge = Host::start_fixture("edge-agent", "fake_workspace_edge.py", &[]);
    let host = Host::start("edge-agent-target");
    let config = OrgConnection {
        base_url: edge.base.clone(),
        user_id: "member".into(),
        device_id: "device".into(),
        access_token: "org-user".into(),
        ..Default::default()
    };
    let mut settings = Settings::in_memory();
    OrgConnections::from(config.clone()).save(&mut settings);
    clarp_core::hosts::remember_with_mode(&mut settings, &host.base, "Mine", "managed", "Team");
    let mut d = Driver::with_settings(&host.base, settings);
    d.engine.bind_workspace(&assigned(&host), &config);

    clarp_net::by_agent::acting(true, || d.engine.send_to(&Session::new("rachel"), "from the agent", false));
    d.engine.send_to(&Session::new("rachel"), "from the person", false);
    d.until("the person's is kept for the computer", |_| !edge.requests("POST", SENDS).is_empty());
    let id = {
        let rows = d.engine.conversation("rachel").unwrap().rows();
        let row = rows.iter().find(|r| r.text == "from the agent").unwrap();
        assert!(row.delivery_failed && !row.pending && !row.delivery_error.is_empty(), "{row:?}");
        row.id.clone()
    };
    // The computer is up. It is sent there then, and says whose it is.
    std::fs::write(edge.dir.join("ready"), b"").unwrap();
    d.engine.start();
    d.until("the person's has arrived", |e| e.connection_state() == "live" && !e.sending());
    d.engine.retry_failed_message("rachel", &id);
    d.until("the agent's has arrived", |_| !host.requests("POST", "/send").is_empty());
    let kept = edge.requests("POST", SENDS);
    assert_eq!(kept.iter().map(|r| r["body"]["text"].as_str().unwrap()).collect::<Vec<_>>(), ["from the person"]);
    let sent = host.requests("POST", "/send");
    assert_eq!((sent[0]["body"]["text"].as_str(), sent[0]["agent_action"].as_str()), (Some("from the agent"), Some("1")));
}

#[test]
fn cold_workspace_sends_wait_for_confirmation_across_connection_start() {
    let edge = Host::start_fixture("edge", "fake_workspace_edge.py", &[]);
    let host = Host::start("edge-target");
    let config = OrgConnection {
        base_url: edge.base.clone(),
        user_id: "member".into(),
        device_id: "device".into(),
        access_token: "org-user".into(),
        ..Default::default()
    };
    let mut settings = Settings::in_memory();
    OrgConnections::from(config.clone()).save(&mut settings);
    clarp_core::hosts::remember_with_mode(&mut settings, &host.base, "Mine", "managed", "Team");
    let mut d = Driver::with_settings(&host.base, settings);
    d.engine.bind_workspace(&assigned(&host), &config);

    for draft in ["h", "he", "hello"] {
        d.engine.set_draft(&ChatKey::Agent(Session::new("rachel")), draft);
    }
    d.until("intent before Send", |_| {
        edge.requests("POST", INTENT).len() == 1
    });
    d.engine.send_to(&Session::new("rachel"), "one", false);
    d.engine.send_to(&Session::new("rachel"), "two", false);
    d.until("both buffered during boot", |e| {
        e.conversation("rachel").is_some_and(|c| {
            c.rows()
                .iter()
                .filter(|r| r.pending && r.send_state == "dispatched")
                .count()
                == 2
        })
    });
    let posts = edge.requests("POST", SENDS);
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
    assert_eq!(edge.requests("POST", INTENT).len(), 1);
    d.engine.send_to(&Session::new("rachel"), "live", false);
    d.until("direct live send", |e| {
        !e.sending() && host.requests("POST", "/send").len() == 1
    });
    assert_eq!(edge.requests("POST", SENDS).len(), 2);
    assert_eq!(host.requests("POST", "/send")[0]["body"]["text"], "live");
}
