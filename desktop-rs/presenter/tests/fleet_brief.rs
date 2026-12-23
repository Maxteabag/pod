use clarp_core::{notify_events::Incoming, protocol::Agent, roster::Roster};
use clarp_presenter::fleet_brief::{Brief, Watch, decision_popup};
use serde_json::json;

#[test]
fn fleet_brief_distinguishes_decisions_helpers_and_provider_state() {
    let mut agents = Vec::new();
    for n in 0..1500 {
        let mut row = json!({"agent_id":format!("id-{n}"), "session":format!("s-{n}"),
            "persona": format!("Agent {n}"), "busy":n<50, "latest_state": if n<50 {"working"} else {"idle"},
            "unread":n==99, "last_message":"never copy this", "cwd":"/private/path"});
        if (10..50).contains(&n) {
            row["role"] = json!("helper");
            row["parent_agent_id"] = json!(format!("id-{}", n % 10));
        }
        if n == 11 {
            row["stalled_since"] = json!(500);
            row["stalled_action"] = json!("stop");
        }
        if n == 25 {
            row["backend_quota"] = json!({"state":"near"});
        }
        if n == 26 {
            row["availability"] = json!({"state":"usage_limit"});
        }
        if n == 27 {
            row["backend_quota"] = json!({"state":"exhausted"});
        }
        if n == 28 {
            row["latest_state"] = json!("offline");
            row["backend_quota"] = json!({"state":"exhausted"});
        }
        let mut agent = Agent::from_json(row.as_object().unwrap());
        agent.unread = n == 99;
        agents.push(agent);
    }
    let roster = Roster::from_agents(agents);
    let incoming = vec![
        json!({"session":"s-10","decision_id":"d1"}),
        json!({"session":"s-10","decision_id":"d1"}),
        json!({"session":"s-10","decision_id":"d2"}),
        json!({"session":"s-99","summary":"progress"}),
    ];
    let brief = Brief::read(&roster, &incoming);
    assert_eq!(
        (brief.working, brief.helpers, brief.offline, brief.unread),
        (49, 39, 1, 1)
    );
    assert_eq!(
        (brief.decisions, brief.ask.len(), brief.watch.len()),
        (2, 1, 4)
    );
    assert_eq!(brief.status(), "49 agents working");
    assert_eq!(Brief::default().status(), "");
    assert_eq!(brief.watch["s-11"], Watch::Stalled);
    assert_eq!(brief.watch["s-25"], Watch::Near);
    assert_eq!(brief.watch["s-26"], Watch::Limited);
    assert_eq!(brief.watch["s-27"], Watch::Limited);
    assert!(!brief.watch.contains_key("s-28"));
    let text = brief.copy_text(&roster, "12:55 UTC", true);
    assert!(text.contains("s-10") && text.contains("s-11") && text.contains("12:55 UTC"));
    assert!(
        !text.contains("never copy this") && !text.contains("/private") && !text.contains("s-99")
    );
}
#[test]
fn fleet_brief_focus_leaves_undo_and_calls_but_filters_activity() {
    let chosen = |event: &str, id: &str| {
        decision_popup(&Incoming {
            event: event.into(),
            decision_id: id.into(),
            ..Default::default()
        })
    };
    for event in [
        "reply",
        "update",
        "helper_report",
        "job_done",
        "account",
        "failed",
    ] {
        assert!(!chosen(event, ""));
    }
    assert!(!chosen("needs_you", ""));
    assert!(chosen("needs_you", "d1"));
    assert!(chosen("answered", "d1"));
    assert!(chosen("call", ""));
}

/// Offline replay of fleet snapshots, with no pairing or backend. By default
/// this covers one complete cycle. CLARP_FLEET_REPLAY_SECONDS extends the same
/// process at a low cadence for observation under a long-lived desktop.
#[test]
#[ignore = "manual sustained fleet replay"]
fn fleet_snapshot_replay() {
    use clarp_core::sidebar::{Sidebar, TreeInput};
    use std::time::{Duration, Instant};

    let duration = Duration::from_secs(
        std::env::var("CLARP_FLEET_REPLAY_SECONDS")
            .map(|s| s.parse().expect("whole seconds"))
            .unwrap_or(0),
    );
    let mut snapshot = json!({"agents": []});
    let rows = snapshot["agents"].as_array_mut().unwrap();
    for n in 0..1500 {
        let mut worker = json!({
            "agent_id": format!("a{n}"), "session":format!("w{n}"),
            "persona": format!("Worker {n}"), "conversation_id":format!("c{n}"),
            "alive":true, "latest_state":"idle", "head_revision": 1
        });
        if n % 5 != 0 {
            worker["role"] = json!("helper");
            worker["parent_agent_id"] = json!(format!("a{}", n - n % 5));
            worker["helper_state"] = json!("done");
        }
        rows.push(worker);
    }
    rows[3]["stalled_since"] = json!(100);
    rows[3]["stalled_action"] = json!("stop");
    rows[1499]["backend_quota"] = json!({"state":"near"});
    rows[1495]["branch_from"] =
        json!({"agent_id":"a0","conversation_id":"c0","message_id":"p","message_revision":1});
    let pending = json!({"decision_id":"one","session":"w4","status":"pending"});
    let routine = json!({"session":"w2","kind":"progress"});
    let mut roster = Roster::new();
    roster.suppress_ops();
    roster.set_stall_feature(true);
    let mut sidebar = Sidebar::default();
    let started = Instant::now();
    let mut tick = 0u64;
    let mut report = Duration::ZERO;
    let mut reconnects = 0u64;
    let mut rotations = 0u64;
    let mut max_ms = 0;
    loop {
        let active = [10, 50, 25, 75][(tick % 4) as usize];
        let agents = snapshot["agents"].as_array_mut().unwrap();
        for (n, row) in agents.iter_mut().enumerate().take(75) {
            let running = n < active;
            row["busy"] = json!(running);
            row["latest_state"] = if running {
                json!("thinking")
            } else {
                json!("idle")
            };
            row["latest_state_ts"] = json!(tick + 1);
            if running {
                row["last_activity"] = json!(1000 * (tick + 1) + ((n * 17) % active) as u64);
            }
            if n % 5 != 0 {
                row["helper_state"] = if running {
                    json!("running")
                } else {
                    json!("done")
                };
            }
        }
        // Every other cycle, rotate the source for one snapshot. Only a
        // matching source can expose the link. Never attach to the new chat.
        let changed_chat = tick % 8 == 3;
        agents[0]["conversation_id"] = if changed_chat {
            json!("other")
        } else {
            json!("c0")
        };
        rotations += u64::from(changed_chat);
        let input = snapshot.as_object().unwrap();
        let before = Instant::now();
        roster.apply_snapshot(input);
        if tick == 0 {
            roster.mark_unread("w1499");
        }
        assert_eq!(roster.len(), 1500);
        assert!(roster.take_changed());
        assert!(roster.take_ops().is_empty());
        let links = roster.branch_links("w1495");
        assert_eq!(links.len(), usize::from(!changed_chat));
        if !changed_chat {
            assert_eq!(links[0].session, "w0");
        }
        let trees: Vec<TreeInput> = roster.sidebar_rows().iter().map(TreeInput::from).collect();
        sidebar.rebuild(&trees);
        assert!(sidebar.tree.hidden.contains("w1499"));
        assert!(!sidebar.tree.hidden.contains("w3"));
        let cards = [pending.clone(), pending.clone(), routine.clone()];
        let brief = Brief::read(&roster, &cards);
        assert_eq!((brief.working, brief.helpers), (active, active * 4 / 5));
        assert_eq!(
            (brief.decisions, brief.unread, brief.watch.len()),
            (1, 1, 2)
        );
        assert_eq!(brief.watch.get("w3"), Some(&Watch::Stalled));
        assert_eq!(brief.watch.get("w1499"), Some(&Watch::Near));
        max_ms = max_ms.max(before.elapsed().as_millis());

        // A duplicate read has no observable roster change. Connection loss
        // preserves the rows, but must not claim the last busy totals are live.
        roster.apply_snapshot(input);
        assert!(!roster.take_changed());
        if tick % 12 == 2 {
            roster.mark_transport_unavailable();
            let held = Brief::read(&roster, &cards);
            assert_eq!((held.working, held.offline, held.watch.len()), (0, 1500, 0));
            roster.apply_snapshot(input);
            assert!(roster.take_changed());
            assert_eq!(Brief::read(&roster, &cards).working, active);
            reconnects += 1;
        }
        tick += 1;
        let elapsed = started.elapsed();
        let done = tick >= 12 && elapsed >= duration;
        if done || elapsed >= report {
            println!(
                "fleet_replay samples={tick} elapsed_s={} reconnects={reconnects} rotations={rotations} max_projection_ms={max_ms}",
                elapsed.as_secs()
            );
            report = elapsed + Duration::from_secs(300);
        }
        if done {
            break;
        }
        if tick >= 12 {
            std::thread::sleep(Duration::from_secs(15).min(duration.saturating_sub(elapsed)));
        }
    }
}
