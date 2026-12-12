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
    assert!(!d.engine.branch_ready("rachel"));
    assert!(!d.engine.branch_from("rachel", Some(("r1", 1))));
    assert!(host.requests("POST", "/agents/rachel/branch").is_empty());
    host.control("/__control/chat-view", json!({"on":true,"branches":true}));
    d.engine.reconnect();
    d.until("capability", |e| e.branch_ready("rachel"));
    assert!(!d.engine.branch_from("rachel", Some(("missing", 1))));
    assert!(!d.engine.branch_from("rachel", Some(("r1", 2))));
    assert!(d.engine.branch_from("rachel", Some(("r1", 1))));
    assert!(
        !d.engine.branch_ready("rachel"),
        "a double-click cannot fork twice"
    );
    assert!(!d.engine.branch_from("rachel", Some(("r2", 2))));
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
    assert_eq!(body["message_revision"], 1);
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
    assert!(d.engine.branch_from("rachel", None));
    d.engine.select("mike");
    d.engine.select("rachel");
    d.until("fork registered", |e| {
        e.roster().branch_links("rachel").len() == 1 && !e.branch_pending("rachel")
    });
    d.settle(Duration::from_millis(100));
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(d.engine.panes().pane_count(), 1);
    d.engine.select("mike");
    d.until("mike loaded", |e| {
        e.conversation("mike").is_some_and(|c| !c.rows().is_empty())
    });
    assert_eq!(
        host.requests("POST", "/agents/rachel/branch")[0]["body"]["message_id"],
        "r2"
    );
    host.control(
        "/__control/chat-view",
        json!({"delay_branch":false,"refuse":true}),
    );
    assert!(d.engine.branch_from("mike", Some(("m1", 1))));
    d.until("failure visible", |e| {
        e.error().contains("confirm the fork")
    });
    assert_eq!(d.engine.selected_session(), "mike");
    assert_eq!(host.requests("POST", "/agents/mike/branch").len(), 1);
}

#[test]
fn reconnect_during_creation_recovers_only_by_reading() {
    let host = Host::start("branch-reconnect");
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"delay_branch":true}),
    );
    let mut d = connected(&host);
    d.until("capability", |e| e.branches_offered("rachel"));
    assert!(d.engine.branch_from("rachel", Some(("r1", 1))));
    d.until("POST on the wire", |_| {
        !host.requests("POST", "/agents/rachel/branch").is_empty()
    });
    d.engine.reconnect();
    assert!(!d.engine.branch_pending("rachel"));
    d.until("live again", |e| {
        e.connected() && e.branches_offered("rachel")
    });
    d.settle(Duration::from_millis(550));
    d.engine.refresh_agents();
    d.until("new roster", |e| {
        e.roster().branch_links("rachel").len() == 1
    });
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(host.requests("POST", "/agents/rachel/branch").len(), 1);
}

#[test]
fn switching_history_preserves_the_contact_and_checks_the_shown_chat() {
    let host = Host::start("branch-saved");
    host.control("/__control/chat-view", json!({"on":true,"branches":true}));
    let mut d = connected(&host);
    d.until("switch guard", |e| e.history_offered("rachel"));
    d.engine.read_saved_chats("rachel");
    d.until("archive loaded", |e| {
        e.saved_chats("rachel").is_some_and(|p| p.ready)
    });
    assert!(!d.engine.switch_chat("mike", "hist-first"));
    assert!(!d.engine.switch_chat("rachel", "hist-absent"));
    assert!(d.engine.switch_chat("rachel", "hist-first"));
    assert!(!d.engine.switch_chat("rachel", "hist-first"));
    d.until("switched", |e| {
        e.conversation("rachel")
            .is_some_and(|c| c.conversation_id() == "switched-c-rachel" && c.rows().len() == 1)
            && e.saved_chats("rachel")
                .is_some_and(|p| p.status == "Conversation switched.")
    });
    let posts = host.requests("POST", "/agents/rachel/sessions/hist-first/restore");
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0]["body"],
        json!({"expected_agent_id":"a1","expected_conversation_id":"c-rachel"})
    );
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(d.engine.panes().pane_count(), 1);
    assert!(host.requests("POST", "/agents").is_empty());
}

#[test]
fn a_switch_receipt_without_a_matching_snapshot_keeps_the_readable_chat() {
    let host = Host::start("branch-stale-history");
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"miss_switch":true}),
    );
    let mut d = connected(&host);
    d.until("switch guard", |e| e.history_offered("rachel"));
    d.engine.read_saved_chats("rachel");
    d.until("loaded", |e| {
        e.saved_chats("rachel").is_some_and(|p| p.ready)
    });
    assert!(d.engine.switch_chat("rachel", ""));
    d.until("unconfirmed", |e| {
        e.saved_chats("rachel")
            .is_some_and(|p| p.status.contains("unconfirmed"))
    });
    assert_eq!(
        host.requests("POST", "/agents/rachel/sessions/new").len(),
        1
    );
    let current = d.engine.conversation("rachel").unwrap();
    assert_eq!(current.conversation_id(), "c-rachel");
    assert_eq!(current.rows().len(), 2);
}
