//! Local reading and incoming focus events continue while a previous
//! selection waits for an acknowledgement from the Host.

mod common;

use clarp_core::transcript_cache::TranscriptCache;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

const HOLD: &str = "/__control/hold-notification-response";

fn writes(host: &Host, method: &str) -> Vec<String> {
    host.requests(method, "/select")
        .iter()
        .map(|r| r["body"]["session"].as_str().unwrap().to_owned())
        .collect()
}

fn held_start(host: &Host, cached: bool) -> Driver {
    host.control(HOLD, json!({"path":"/select","once":true}));
    let mut d = if cached {
        let dir = host.dir.join("cache");
        let roster = json!({"agents":[{"session":"rachel","agent_id":"a1","persona":"Rachel"}]});
        TranscriptCache::new(&dir)
            .save_roster(&host.base, roster.as_object().unwrap())
            .unwrap();
        let mut d = Driver::with_transcript_cache(&host.base, &dir);
        d.engine.start();
        assert_eq!(
            d.engine.selected_session(),
            "rachel",
            "restored before the first pump"
        );
        d
    } else {
        let mut d = Driver::new(&host.base);
        d.connect();
        d
    };
    // Wait only for arrival. Rachel cannot finish until the test releases her.
    d.until("first selection held", |e| {
        e.connected()
            && e.roster().find("mike").is_some()
            && !host.requests("HELD", "/select").is_empty()
    });
    assert_eq!(writes(host, "POST"), ["rachel"]);
    d.engine.select("mike");
    assert_eq!(d.engine.selected_session(), "mike");
    d.until("Mike's rows load independently of focus", |e| {
        e.conversation("mike").is_some_and(|c| !c.rows().is_empty())
    });
    assert!(writes(host, "APPLIED").is_empty());
    d
}

fn release(host: &Host, d: &mut Driver, expected: &[&str]) {
    let before = writes(host, "POST");
    host.control(HOLD, json!({}));
    let mut last = None;
    d.until_within(
        "the final focus reached the Host",
        Duration::from_secs(5),
        |_, _| {
            let trace = (writes(host, "POST"), writes(host, "APPLIED"));
            let complete = trace.1.len() >= expected.len();
            if last.as_ref() != Some(&trace) {
                eprintln!("focus POST and APPLIED {trace:?}");
                last = Some(trace);
            }
            complete
        },
    );
    d.settle(Duration::from_millis(100));
    let received = writes(host, "POST");
    let applied = writes(host, "APPLIED");
    assert_eq!(
        before,
        ["rachel"],
        "before release {before:?}, received {received:?}, applied {applied:?}"
    );
    assert_eq!(received, expected, "applied {applied:?}");
    assert_eq!(applied, expected);
}

#[test]
fn restoring_then_selecting_keeps_local_rows_and_other_clients_independent() {
    for cached in [false, true] {
        let host = Host::start_fixture(
            if cached { "focus-cache" } else { "focus-fresh" },
            "focus_host.py",
            &[],
        );
        let mut d = held_start(&host, cached);
        for name in ["mike", "rachel"] {
            host.control(
                "/__control/event",
                json!({"type":"agent-focus", "session":name}),
            );
            d.until("the roster follows another client", |e| {
                e.roster().find(name).is_some_and(|agent| agent.focused)
            });
            assert_eq!(d.engine.selected_session(), "mike");
        }
        release(&host, &mut d, &["rachel", "mike"]);
        assert_eq!(d.engine.selected_session(), "mike");
        assert!(d.engine.roster().find("rachel").unwrap().focused);
        assert!(!d.engine.roster().find("mike").unwrap().focused);
    }
}

#[test]
fn a_blank_workspace_discards_the_unsent_focus_but_keeps_the_in_flight_barrier() {
    let host = Host::start_fixture("focus-clear", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.with_panes(|p| p.set_active_session(""));
    assert!(d.engine.selected_session().is_empty());
    d.engine.select("rachel");
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn a_pair_room_discards_pending_agent_focus() {
    let host = Host::start_fixture("focus-room", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.select("pair:a1:a2");
    d.until("pair room opens", |e| {
        e.conversation("pair:a1:a2")
            .is_some_and(|c| !c.rows().is_empty())
    });
    d.engine.select("rachel");
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn an_artifact_keeps_the_underlying_chat_focus() {
    let host = Host::start_fixture("focus-artifact", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.with_panes(|p| p.open_artifact_pane(""));
    assert_eq!(d.engine.selected_session(), "mike");
    release(&host, &mut d, &["rachel", "mike"]);
}

#[test]
fn quiet_agents_leave_no_agent_focus_waiting() {
    let host = Host::start_fixture("focus-quiet", "focus_host.py", &[]);
    host.control("/__control/add-agent", json!({"session":"quiet"}));
    host.control(
        "/__control/agent",
        json!({"session":"quiet","set":{"is_janitor":true}}),
    );
    let mut d = held_start(&host, false);
    assert!(d.engine.roster().find("quiet").unwrap().janitor);
    d.engine.select("quiet");
    assert_eq!(d.engine.selected_session(), "quiet");
    d.engine.select("rachel");
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn a_truncated_previous_acknowledgement_does_not_fail_the_open_chat() {
    let host = Host::start_fixture("focus-truncate", "focus_host.py", &[]);
    host.control(HOLD, json!({"path":"/select","once":true,"truncate":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("first selection held", |_| {
        !host.requests("HELD", "/select").is_empty()
    });
    d.engine.select("mike");
    host.control(HOLD, json!({}));
    d.until("Mike opens despite an interrupted acknowledgement", |e| {
        e.conversation("mike").is_some_and(|c| !c.rows().is_empty())
            && !host.requests("TRUNCATED", "/select").is_empty()
            && !writes(&host, "APPLIED").is_empty()
    });
    d.settle(Duration::from_millis(100));
    assert_eq!(writes(&host, "POST"), ["rachel", "mike"]);
    assert_eq!(writes(&host, "APPLIED"), ["mike"]);
    assert_eq!(d.engine.selected_session(), "mike");
    assert!(d.engine.error().is_empty(), "{}", d.engine.error());
}
