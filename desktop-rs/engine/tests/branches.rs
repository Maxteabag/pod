//! Independent branches against the desktop's fixture Host.
mod common;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

fn connected(host: &Host) -> Driver {
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select("rachel");
    d.until("stored messages", |e| {
        e.conversation("rachel")
            .is_some_and(|c| c.rows().len() == 2)
    });
    d
}

#[test]
fn conversation_branches_are_gated_and_split_the_exact_message_once() {
    let host = Host::start("branch-create");
    let mut d = connected(&host);
    assert!(!d.engine.branch_from("rachel", "r1"));
    assert!(host.requests("POST", "/agents/rachel/branch").is_empty());
    host.control("/__control/chat-view", json!({"on":true,"branches":true}));
    d.engine.reconnect();
    d.until("capability", |e| {
        e.connected() && e.branches_offered("rachel")
    });
    assert!(!d.engine.branch_from("rachel", "missing"));
    assert!(d.engine.branch_from("rachel", "r1"));
    assert!(!d.engine.branch_from("rachel", "r2"));
    d.until("fork open", |e| {
        e.panes().pane_count() == 2
            && e.roster().branch_links("rachel").len() == 1
            && e.conversation(e.selected_session())
                .is_some_and(|c| c.rows().len() == 1)
    });
    let posts = host.requests("POST", "/agents/rachel/branch");
    assert_eq!(posts.len(), 1);
    let body = &posts[0]["body"];
    assert_eq!(body["message_id"], "r1");
    assert_eq!(body["agent_id"], "a1");
    assert_eq!(body["conversation_id"], "c-rachel");
    assert!(body["request_id"].as_str().unwrap().len() >= 16);
    let fork = d.engine.selected_session().to_string();
    assert_ne!(fork, "rachel");
    assert_eq!(
        d.engine.conversation(&fork).unwrap().rows()[0].text,
        "Hello"
    );
    assert!(host.requests("POST", "/send").is_empty());
    assert!(d.engine.follow_branch(&fork, "rachel", true));
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(
        d.engine.panes().pane_count(),
        2,
        "compare focuses an existing pane"
    );
    assert!(!d.engine.follow_branch("rachel", "mike", true));
}

#[test]
fn conversation_branch_delayed_completion_or_refusal_cannot_take_focus() {
    let host = Host::start("branch-delay");
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"delay_branch":true}),
    );
    let mut d = connected(&host);
    d.until("capability", |e| e.branches_offered("rachel"));
    assert!(d.engine.branch_from("rachel", ""));
    d.engine.select("mike");
    d.until("fork registered", |e| {
        e.roster().branch_links("rachel").len() == 1 && !e.branch_pending("rachel")
    });
    d.settle(Duration::from_millis(100));
    assert_eq!(d.engine.selected_session(), "mike");
    assert_eq!(d.engine.panes().pane_count(), 1);
    assert_eq!(
        host.requests("POST", "/agents/rachel/branch")[0]["body"]["message_id"],
        "r2"
    );
    host.control(
        "/__control/chat-view",
        json!({"delay_branch":false,"refuse":true}),
    );
    assert!(d.engine.branch_from("mike", "m1"));
    d.until("failure visible", |e| {
        e.error().contains("confirm the fork")
    });
    assert_eq!(d.engine.selected_session(), "mike");
    assert_eq!(host.requests("POST", "/agents/mike/branch").len(), 1);
}
