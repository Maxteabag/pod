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
            "branch_from":{"agent_id":"a","conversation_id":"c","message_id":"m"}}),
        ),
        agent(json!({"session":"worker","agent_id":"h","role":"helper","parent_agent_id":"a"})),
        agent(
            json!({"session":"partial","agent_id":"p","branch_from":{"agent_id":"a","conversation_id":"c"}}),
        ),
    ];
    let merge = |agents| {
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
fn lineage_index_follows_patch_rotation_removal_and_ambiguous_ids() {
    let origin = json!({"session":"origin","agent_id":"a","conversation_id":"source"});
    let child = json!({"session":"child","agent_id":"b","conversation_id":"branch",
        "branch_from":{"agent_id":"a","conversation_id":"source","message_id":"m"}});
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
