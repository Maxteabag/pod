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
        if n >= 10 && n < 50 {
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
