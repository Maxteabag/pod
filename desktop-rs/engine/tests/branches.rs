//! Independent branches against the desktop's fixture Host.
mod common;
use clarp_core::chat_key::Session;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

fn connected(host: &Host) -> Driver {
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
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
fn conversation_branch_reselects_the_child_by_identity_when_the_list_changes() {
    let host = Host::start("branch-choices");
    host.control("/__control/chat-view", json!({"on":true,"branches":true}));
    let mut d = connected(&host);
    d.until("source ready", |e| e.branch_ready("rachel"));
    let pane = d.engine.panes().active_pane_id().to_owned();
    for (row, revision, child) in [("r1", 1, "fork-2"), ("r2", 2, "fork-3")] {
        assert!(d.engine.branch_from("rachel", Some((row, revision))));
        d.until("child read", |e| {
            e.selected_session() == child
                && e.conversation(child)
                    .is_some_and(|chat| !chat.rows().is_empty())
        });
        let (links, cursor) = d.engine.branch_choices(&pane, "rachel");
        assert_eq!(links[cursor].session, child);
        assert_eq!(links[cursor].branch_from.as_ref().unwrap().message_id, row);
        assert!(d.engine.follow_branch(child, "rachel", false));
    }
    let selected = |e: &clarp_engine::Engine, pane: &str| {
        let (links, index) = e.branch_choices(pane, "rachel");
        links
            .get(index)
            .map(|a| a.session.clone())
            .unwrap_or_default()
    };
    assert_eq!(selected(&d.engine, &pane), "fork-3");
    assert!(d.engine.next_branch(&pane, "rachel"));
    assert_eq!(selected(&d.engine, &pane), "fork-2");
    assert!(d.engine.next_branch(&pane, "rachel"));
    // Temporarily remove the earlier sibling, then return it before the
    // selected child in sort order. An index would point to the wrong one.
    for (role, n) in [("helper", 1), ("agent", 2)] {
        host.control(
            "/__control/agent",
            json!({"session":"fork-2","set":{"role":role}}),
        );
        d.until("sibling updated", |e| {
            e.roster().branch_links("rachel").len() == n
        });
        assert_eq!(selected(&d.engine, &pane), "fork-3");
    }
    d.engine.reconnect();
    d.until("same Host reconnected", |e| {
        e.branch_ready("rachel") && e.roster().branch_links("rachel").len() == 2
    });
    assert_eq!(selected(&d.engine, &pane), "fork-3");
    d.engine
        .with_panes(|tree| tree.split_active("vertical", &Session::new("rachel")));
    let second = d.engine.panes().active_pane_id().to_owned();
    assert_ne!(second, pane);
    assert_eq!(selected(&d.engine, &second), "fork-2");
    assert!(d.engine.next_branch(&second, "rachel"));
    assert_eq!(selected(&d.engine, &second), "fork-3");
    assert!(d.engine.next_branch(&pane, "rachel"));
    assert_eq!(selected(&d.engine, &pane), "fork-2");
    assert_eq!(selected(&d.engine, &second), "fork-3");
    assert!(d.engine.follow_branch("rachel", "fork-3", true));
    assert!(d.engine.follow_branch("fork-3", "rachel", false));
    assert_eq!(d.engine.panes().active_pane_id(), second);
    assert_eq!(selected(&d.engine, &pane), "fork-2");
    assert_eq!(selected(&d.engine, &second), "fork-3");
    assert_eq!(d.engine.panes().pane_count(), 4);
    assert_eq!(host.requests("POST", "/agents/rachel/branch").len(), 2);
    assert!(host.requests("POST", "/send").is_empty());
}

#[test]
fn conversation_branch_history_failure_survives_dismiss_and_clears_only_its_own_banner() {
    let host = Host::start("branch-history-errors");
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"hold_fork_log":true}),
    );
    let mut d = connected(&host);
    d.until("source ready", |e| e.branch_ready("rachel"));
    assert!(d.engine.branch_from("rachel", Some(("r1", 1))));
    let fork = "fork-2";
    d.until("first read", |e| {
        e.selected_session() == fork
            && host
                .requests("GET", "/log")
                .iter()
                .any(|r| r["query"]["session"] == fork)
    });
    host.control("/__control/chat-view", json!({"hold_fork_log":false}));
    d.until("a refused first page", |e| {
        e.conversation(fork).is_some_and(|c| c.history_failed())
    });
    d.engine.dismiss_error();
    assert!(d.engine.error().is_empty());
    let c = d.engine.conversation(fork).unwrap();
    assert!(c.error().is_empty() && c.history_failed() && c.is_empty());
    d.engine.report_error("A different action failed");
    d.engine.refresh_session(&Session::new(fork));
    d.until("read after dismissal", |e| {
        e.conversation(fork)
            .is_some_and(|c| !c.history_failed() && !c.is_empty())
    });
    assert_eq!(d.engine.error(), "A different action failed");
    d.engine.clear_error();
    assert_eq!(host.requests("POST", "/agents/rachel/branch").len(), 1);
}

#[test]
fn conversation_branch_log_waits_through_a_gateway_retry() {
    let host = Host::start("branch-log-backoff");
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"fork_unavailable":true}),
    );
    let mut d = connected(&host);
    d.until("source ready", |e| e.branch_ready("rachel"));
    assert!(d.engine.branch_from("rachel", None));
    let fork = "fork-2";
    d.until("automatic retry scheduled", |e| {
        e.selected_session() == fork
            && e.outage_active()
            && e.conversation(fork)
                .is_some_and(|c| c.is_empty() && !c.loading())
            && !e.log_pending(fork)
    });
    assert!(d.engine.log_waiting(fork));
    assert!(d.engine.error().is_empty());
    host.control("/__control/chat-view", json!({"fork_unavailable":false}));
    d.until("self-recovered", |e| {
        e.conversation(fork).is_some_and(|c| c.rows().len() == 2) && !e.log_waiting(fork)
    });
    assert_eq!(host.requests("POST", "/agents/rachel/branch").len(), 1);
    assert!(host.requests("POST", "/send").is_empty());
}

#[test]
fn conversation_branch_first_read_stays_deferred_until_a_pane_shows_it() {
    let host = Host::start("branch-viewport");
    for endpoint in ["/__control/live", "/__control/viewport"] {
        host.control(endpoint, json!({"on":true}));
    }
    host.control(
        "/__control/chat-view",
        json!({"on":true,"branches":true,"delay_branch":true}),
    );
    let mut d = connected(&host);
    d.until("viewport follows source", |e| {
        e.branch_ready("rachel")
            && e.viewport_effective()
                .is_some_and(|(_, visible)| visible == ["rachel"])
    });
    assert!(d.engine.branch_from("rachel", Some(("r1", 1))));
    d.engine.select(&Session::new("mike"));
    d.engine.select(&Session::new("rachel"));
    d.until("fork visible only in the roster", |e| {
        !e.branch_pending("rachel") && e.roster().branch_links("rachel").len() == 1
    });
    assert_eq!(d.engine.panes().pane_count(), 1);
    let fork = "fork-2";
    d.engine.refresh_session(&Session::new(fork));
    assert!(d.engine.log_waiting(fork) && !d.engine.log_pending(fork));
    assert!(
        !host
            .requests("GET", "/log")
            .iter()
            .any(|r| r["query"]["session"] == fork)
    );
    assert!(d.engine.follow_branch("rachel", fork, true));
    d.until("read after opening", |e| {
        e.conversation(fork).is_some_and(|c| c.rows().len() == 1) && !e.log_waiting(fork)
    });
    assert_eq!(host.requests("POST", "/agents/rachel/branch").len(), 1);
    assert!(host.requests("POST", "/send").is_empty());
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
    d.engine.select(&Session::new("mike"));
    d.engine.select(&Session::new("rachel"));
    d.until("fork registered", |e| {
        e.roster().branch_links("rachel").len() == 1 && !e.branch_pending("rachel")
    });
    d.settle(Duration::from_millis(100));
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(d.engine.panes().pane_count(), 1);
    d.engine.select(&Session::new("mike"));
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
