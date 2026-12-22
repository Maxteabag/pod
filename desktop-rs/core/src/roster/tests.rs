use serde_json::json;

use super::*;
    

    #[test]
    fn suppress_ops_tracks_changes_and_sidebar_rows_omits_heavy_json_vecs() {
        let mut roster = Roster::new();
        roster.suppress_ops();
        let snapshot = json!({
            "agents": [{
                "agent_id": "a1",
                "session": "rachel",
                "persona": "Rachel",
                "backend": "claude",
                "latest_state": "idle",
                "alive": true,
                "last_activity": 1000,
                "schedules": [{"title": "Nightly", "cron": "0 3 * * *"}],
                "mcp_servers": [{"name": "github"}]
            }]
        });
        roster.apply_snapshot(snapshot.as_object().unwrap());
        assert!(roster.take_ops().is_empty(), "suppressed ops emit no AgentRow clones");
        roster.mark_unread("rachel");
        assert!(roster.take_changed(), "mutation still sets changed flag");
        assert!(!roster.take_changed(), "take_changed resets flag");

        let sidebar = roster.sidebar_rows();
        assert_eq!(sidebar.len(), 1);
        assert_eq!(sidebar[0].session, "rachel");
        assert!(sidebar[0].unread);
        assert!(sidebar[0].schedules.is_empty());
        assert!(sidebar[0].mcp_servers.is_empty());

        let full = roster.present_session("rachel").unwrap();
        assert_eq!(full.schedules.len(), 1);
        assert_eq!(full.mcp_servers.len(), 1);
    }

    #[test]
    fn sidebar_rows_excludes_janitors_while_keeping_them_accessible_in_roster() {
        let mut roster = Roster::new();
        let snapshot = json!({
            "agents": [
                {
                    "agent_id": "a-rachel",
                    "session": "rachel",
                    "persona": "Rachel",
                    "latest_state": "idle",
                    "last_activity": 500
                },
                {
                    "agent_id": "a-helper",
                    "session": "rachel-helper",
                    "persona": "Helper",
                    "role": "helper",
                    "parent_agent_id": "a-rachel",
                    "helper_state": "running",
                    "last_activity": 450
                },
                {
                    "agent_id": "a-goal",
                    "session": "clarp-goal-keeper",
                    "persona": "Goal keeper",
                    "role": "janitor",
                    "is_janitor": true,
                    "latest_state": "thinking",
                    "busy": true,
                    "last_activity": 600
                },
                {
                    "agent_id": "a-legacy",
                    "session": "legacy-janitor",
                    "persona": "Legacy Janitor",
                    "is_janitor": true,
                    "latest_state": "waiting",
                    "last_activity": 550
                },
                {
                    "agent_id": "a-role-only",
                    "session": "role-janitor",
                    "persona": "Role Janitor",
                    "role": "janitor",
                    "latest_state": "waiting",
                    "last_activity": 525
                }
            ]
        });
        roster.apply_snapshot(snapshot.as_object().unwrap());

        for s in ["rachel", "clarp-goal-keeper", "legacy-janitor", "role-janitor"] {
            roster.mark_unread(s);
            roster.set_counted_unread(s, 3);
        }

        let sidebar = roster.sidebar_rows();
        let sidebar_sessions: Vec<&str> = sidebar.iter().map(|r| r.session.as_str()).collect();
        assert_eq!(sidebar_sessions, ["rachel", "rachel-helper"]);
        assert_eq!(sidebar.iter().filter(|r| r.unread).count(), 1);

        // Janitors remain in Roster so the Janitors surface can open their chat.
        for s in ["clarp-goal-keeper", "legacy-janitor", "role-janitor"] {
            let agent = roster.find(s).expect("janitor must remain in roster");
            assert!(agent.janitor && agent.quiet, "{s} should be marked janitor and quiet");
            assert!(!agent.unread && agent.unread_count == 0, "{s} must never be unread");
            let presented = roster.present_session(s).expect("janitor must still be presentable");
            assert!(presented.janitor && presented.is_janitor());
        }

        // Patching role to "janitor" hides an agent from the sidebar; demoting restores it.
        roster.patch_row("rachel", json!({"role": "janitor"}).as_object().unwrap());
        assert!(roster.find("rachel").unwrap().janitor);
        assert!(roster.find("rachel").unwrap().quiet);
        assert_eq!(
            roster.sidebar_rows().iter().map(|r| r.session.as_str()).collect::<Vec<_>>(),
            ["rachel-helper"]
        );

        roster.patch_row(
            "rachel",
            json!({"is_janitor": false, "role": "agent"}).as_object().unwrap(),
        );
        assert!(!roster.find("rachel").unwrap().janitor);
        assert!(!roster.find("rachel").unwrap().quiet);
        assert_eq!(
            roster.sidebar_rows().iter().map(|r| r.session.as_str()).collect::<Vec<_>>(),
            ["rachel", "rachel-helper"]
        );

        // Archived janitors are also excluded from archived sidebar_rows().
        let mut archived = Roster::archived();
        let archived_snapshot = json!({
            "agents": [
                {"agent_id": "a-old", "session": "old-chat", "archived_at": 100, "last_activity": 100},
                {"agent_id": "a-old-j", "session": "old-janitor", "role": "janitor", "is_janitor": true, "archived_at": 200, "last_activity": 200}
            ]
        });
        archived.apply_snapshot(archived_snapshot.as_object().unwrap());
        assert_eq!(
            archived.sidebar_rows().iter().map(|r| r.session.as_str()).collect::<Vec<_>>(),
            ["old-chat"]
        );
        assert!(archived.find("old-janitor").is_some());
    }

fn swarm(size: i64, active: i64, tick: i64) -> Object {
    let agents: Vec<_> = (0..size).map(|n| {
        let recent = if n < active { size * (tick+1) + if tick%2 == 0 { n } else { active-n }} else {n};
        let mut row = json!({"session":format!("agent-{n}"), "agent_id":format!("a{n}"),
            "conversation_id":format!("c{n}"),"persona":format!("Worker {n}"),"last_activity":recent,
            "latest_state": if n<active {"working"} else {"idle"}, "busy":n<active,"head_revision":1});
        if n>0 && n%5 != 0 {
            row["role"]=json!("helper");
            row["parent_agent_id"]=json!(format!("a{}",n-n%5));
            row["helper_state"]=if n<active {json!("running")} else {json!("done")};
        }
        row
    }).collect();
    json!({"agents":agents}).as_object().unwrap().clone()
}

#[test]
fn fleet_scale_matches_incremental_rows_and_preserves_unread_at_1500() {
    let mut before = Roster::new();
    let mut after = Roster::new();
    before.suppress_ops();
    after.suppress_ops();
    for (n, active, tick) in [(1500,10,0),(1500,50,1),(1500,50,1),(1490,50,2),(1500,0,3)] {
        let snapshot=swarm(n,active,tick);
        before.reconcile(&snapshot,false);
        after.apply_snapshot(&snapshot);
        assert_eq!(after.agents(),before.agents());
        assert_eq!(after.by_session,before.by_session);
        assert_eq!(after.running_helpers_by_parent,before.running_helpers_by_parent);
        assert_eq!(after.take_changed(),before.take_changed());
        assert!(after.take_ops().is_empty());
        after.apply_snapshot(&snapshot);
        assert!(!after.take_changed(),"identical input must keep all rows still");
        before.mark_unread("agent-6");
        after.mark_unread("agent-6");
        assert!(after.find("agent-6").unwrap().unread);
    }
}

#[test]
#[ignore = "manual timing of the engine's snapshot path"]
fn fleet_scale_measure_snapshot_reconciliation() {
    use std::time::Instant;
    for active in [10,50,1500] {
        let inputs:Vec<_> = (0..12).map(|tick|swarm(1500,active,tick)).collect();
        let mut pair = [Roster::new(),Roster::new()];
        let mut durations = [Vec::new(),Vec::new()];
        for roster in &mut pair {
            roster.suppress_ops();
            roster.apply_snapshot(&inputs[0]);
        }
        for (i, input) in inputs.iter().enumerate().skip(1) {
            for which in [i%2,1-i%2] {
                let started = Instant::now();
                pair[which].reconcile(input,which==1);
                durations[which].push(started.elapsed().as_micros());
            }
            assert_eq!(pair[0].agents(),pair[1].agents());
        }
        for samples in &mut durations {samples.sort_unstable();}
        println!("fleet 1500 / {active} active · 11 snapshots · median µs {} -> {} · p90 µs {} -> {}",
            durations[0][5],durations[1][5],durations[0][9],durations[1][9]);
    }
}
