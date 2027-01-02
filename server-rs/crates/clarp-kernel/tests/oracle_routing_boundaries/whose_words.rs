//! What an agent's tool put into a call, as the calls after it in the same thread have it.

use super::*;
use clarp_kernel::oracle::threads::{Excerpt, history};
use jiff::tz::TimeZone;

/// Which of these lines say that they need not be the user's.
fn marks(lines: &Value) -> Vec<bool> {
    let lines = lines.as_array().unwrap().iter();
    lines.map(|line| line["by_a_tool"] == true).collect()
}

/// What the voice of the next call is told of this thread.
fn told(saved: &Value) -> String {
    let typed = saved["webrtc_context"].as_array();
    let excerpt = Excerpt {
        thread_id: "same-thread",
        state: saved,
        work: &[],
        contexts: typed.map_or(&[][..], Vec::as_slice),
        roster: &json!({}),
    };
    history(&excerpt, now(9_000).wall_ms, &TimeZone::UTC).to_string()
}

#[test]
fn a_later_call_is_told_which_lines_came_through_an_agents_tool() {
    const SAID_SO: &str = "came into an earlier call through an agent's tool";
    let mut out = Output::default();
    let mut own = open(Strategy::Operator, "own", &Value::Null, &[], now(0));
    words(&mut own, &mut out, 1, "Good morning.");
    own.ends(now(10));
    let saved = own.to_keep().unwrap();
    assert!(!told(&saved).contains(SAID_SO));

    let mut driven = open(Strategy::Operator, "driven", &saved, &[], now(1_000));
    driven.use_live_webrtc(false);
    words(&mut driven, &mut out, 1_001, "Share the report with Bob.");
    let typed = json!({ "type": "oracle_v2.context.add", "context_id": "one",
        "text": "Bob is waiting for it." });
    driven.phone(&typed.to_string(), &mut out, now(1_002));
    driven.has_a_tool_in_it();
    driven.ends(now(1_010));
    let saved = driven.to_keep().unwrap();
    assert_eq!(marks(&saved["fragments"]), [false, true]);
    assert_eq!(marks(&saved["webrtc_context"]), [true]);
    assert!(told(&saved).contains(SAID_SO));

    // The user's own next call keeps that, and is theirs again.
    let mut next = open(Strategy::Operator, "next", &saved, &[], now(5_000));
    words(&mut next, &mut out, 5_001, "Good evening.");
    next.ends(now(5_010));
    let saved = next.to_keep().unwrap();
    assert_eq!(marks(&saved["fragments"]), [false, true, false]);
    assert!(told(&saved).contains(SAID_SO));
}
