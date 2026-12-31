//! Host-qualified lineage stays independent of helper ownership.
use clarp_core::all_hosts::{self, HostRoster};
use clarp_core::branches::eligible;
use clarp_core::protocol::{Agent, Message};
use clarp_core::roster::Roster;
use serde_json::{Value, json};

fn agent(value: Value) -> Agent {
    Agent::from_json(value.as_object().unwrap())
}

#[test]
fn conversation_branches_follow_visible_identity_not_name_or_helper_owner() {
    let primary = vec![agent(
        json!({"session":"source","agent_id":"a","conversation_id":"c"}),
    )];
    let mut peers = vec![
        agent(json!({"session":"original","agent_id":"a","conversation_id":"c"})),
        agent(
            json!({"session":"branch","agent_id":"b","conversation_id":"other",
            "branch_from":{"agent_id":"a","conversation_id":"c","message_id":"m","message_revision":1}}),
        ),
        agent(json!({"session":"worker","agent_id":"h","role":"helper","parent_agent_id":"a"})),
        agent(
            json!({"session":"partial","agent_id":"p","branch_from":{"agent_id":"a","conversation_id":"c"}}),
        ),
    ];
    let merge = |agents: &[Agent]| {
        Roster::from_agents(all_hosts::merge(
            &[
                HostRoster {
                    server_id: "local",
                    label: "local",
                    agents: &primary,
                    reachable: true,
                },
                HostRoster {
                    server_id: "peer",
                    label: "peer",
                    agents,
                    reachable: true,
                },
            ],
            true,
        ))
    };
    let roster = merge(&peers);
    assert!(roster.branch_links("source").is_empty());
    assert_eq!(roster.branch_links("@peer/original").len(), 1);
    assert_eq!(
        roster.branch_links("@peer/branch")[0].session,
        "@peer/original"
    );
    assert_eq!(
        roster.branch_links("@peer/original")[0].session,
        "@peer/branch"
    );
    assert!(roster.branch_links("@peer/worker").is_empty());
    assert_eq!(roster.branch_summary("@peer/worker"), (None, 0));
    assert_eq!(roster.branch_summary("source"), (None, 0));
    assert_eq!(roster.branch_summary("@peer/original"), (None, 1));
    assert_eq!(roster.branch_summary("@peer/branch"), (roster.find("@peer/original"), 0));
    // A partial helper update can carry only one of the two ownership
    // fields. Neither kind of row can be an independent fork.
    peers[1].role = "helper".into();
    assert!(merge(&peers).branch_links("@peer/branch").is_empty());
    peers[1].role.clear();
    peers[1].parent_agent_id = "a".into();
    assert!(merge(&peers).branch_links("@peer/branch").is_empty());
    peers[1].parent_agent_id.clear();
    assert_eq!(merge(&peers).branch_links("@peer/branch").len(), 1);
    peers[0].conversation_id = "rotated".into();
    assert!(merge(&peers).branch_links("@peer/branch").is_empty());
    peers[1].patch(json!({"conversation_id":"new"}).as_object().unwrap());
    assert!(peers[1].branch_from.is_none());
}

#[test]
fn conversation_branch_requires_a_committed_chat_row() {
    let valid = json!({"id":"u","role":"user","text":"last word","revision":1});
    let can = |msg: Value| eligible(&Message::from_json(msg.as_object().unwrap()));
    assert!(can(valid.clone()));
    for (field, value) in [
        ("revision", json!(0)),
        ("id", json!("")),
        ("role", json!("system")),
        ("text", json!("  ")),
        ("automated", json!(true)),
        ("tool_name", json!("Run")),
    ] {
        let mut bad = valid.clone();
        bad[field] = value;
        assert!(!can(bad), "{field}");
    }
}

#[test]
fn a_reused_id_cannot_move_a_clicked_cut_even_beyond_a_history_page() {
    let message = |id: &str, revision: i64| {
        let value = json!({"id":id,"role":"assistant","text":"answer","revision":revision});
        Message::from_json(value.as_object().unwrap())
    };
    let mut rows = vec![message("r-1", 2)];
    rows.extend((3..204).map(|n| message(&format!("r-{n}"), n)));
    let source = clarp_core::branches::Source {
        agent_id: "a".into(),
        conversation_id: "c".into(),
        message_id: "r-1".into(),
        message_revision: 2,
    };
    assert!(source.matches(&rows[0]));
    assert!(clarp_core::branches::exact(&rows, "r-1", 2).is_some());
    rows.push(message("r-1", 204));
    assert!(!source.matches(rows.last().unwrap()));
    assert!(clarp_core::branches::exact(&rows, "r-1", 2).is_none());
    assert!(clarp_core::branches::exact(&rows, "r-1", 204).is_none());
    assert!(clarp_core::branches::exact(&rows[1..], "r-1", 2).is_none());
}

#[test]
fn lineage_index_follows_patch_rotation_removal_and_ambiguous_ids() {
    let origin = json!({"session":"origin","agent_id":"a","conversation_id":"source"});
    let child = json!({"session":"child","agent_id":"b","conversation_id":"branch",
        "branch_from":{"agent_id":"a","conversation_id":"source","message_id":"m","message_revision":1}});
    let duplicate = json!({"session":"alias","agent_id":"a","conversation_id":"source"});
    for batch in [false, true] {
        let mut roster = Roster::new();
        if batch {
            roster.suppress_ops();
        }
        for (agents, count) in [
            (json!([origin, child]), 1),
            (json!([origin, child, duplicate]), 0),
            (json!([origin, child]), 1),
            (json!([child]), 0),
            (json!([child, origin]), 1),
        ] {
            roster.apply_snapshot(json!({"agents":agents}).as_object().unwrap());
            assert_eq!(roster.branch_links("child").len(), count);
        }
        roster.patch_row(
            "origin",
            json!({"conversation_id":"new"}).as_object().unwrap(),
        );
        assert!(roster.branch_links("child").is_empty());
        roster.replace_row(origin.as_object().unwrap());
        assert_eq!(roster.branch_links("child").len(), 1);
        roster.patch_row("child", json!({"branch_from":null}).as_object().unwrap());
        assert!(roster.branch_links("origin").is_empty());
    }
}

#[test]
fn conversation_branch_comparison_preserves_zoomed_and_deep_workspaces() {
    use clarp_core::panes::PaneTree;
    let chat = clarp_core::chat_key::Session::new;
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("source"));
    panes.show_related(&chat("first"), true);
    panes.toggle_zoom();
    panes.show_related(&chat("source"), false);
    assert_eq!(panes.active_session(), "source");
    assert_eq!(panes.pane_count(), 2);
    panes.show_related(&chat("first"), true);
    assert_eq!(panes.visible_sessions(), ["source", "first"]);
    for n in 1..=20 {
        panes.show_related(&chat(&format!("sibling-{n}")), true);
    }
    assert_eq!(panes.active_session(), "sibling-20");
    let mut restored = PaneTree::new();
    assert!(restored.load_state(&panes.save_state()));
    assert_eq!(restored.visible_sessions(), panes.visible_sessions());
}

#[test]
fn a_reused_session_cannot_inherit_another_agents_attention_or_history() {
    let mut roster = Roster::new();
    roster.suppress_ops();
    let before = json!({"session":"cut","agent_id":"old","conversation_id":"same","last_activity":300,
        "latest_state_ts":400,"latest_state":"thinking","status_text":"Private work",
        "last_message":"Old text","head_revision":10,"queued_turn_count":2,"queue_revision":5});
    let after = json!({"session":"cut","agent_id":"new","conversation_id":"same","latest_state":"idle",
        "last_activity":1,"latest_state_ts":2,"head_revision":1});
    roster.apply_snapshot(json!({"agents":[before]}).as_object().unwrap());
    roster.mark_unread("cut");
    roster.apply_snapshot(json!({"agents":[after]}).as_object().unwrap());
    let row = roster.find("cut").unwrap();
    assert_eq!(row.agent_id, "new");
    assert_eq!((row.last_activity, row.queued_turn_count), (1, 0));
    assert!(row.status_text.is_empty() && row.last_message.is_empty());
    assert!(!row.unread && !row.busy);
}
