use std::collections::BTreeMap;

use serde_json::json;

use crate::cli::{
    About, Ask, EXIT_CLOSED, EXIT_OWNER_AHEAD, format_refusal, owner_of, parse_argv,
    strip_tool_prefix,
};
use crate::events::{
    KEEPER_EVENTS_PAGE_LIMIT, bookkeeping_job_id, bookkeeping_wake_prefix,
    clamp_keeper_event_cursor, is_bookkeeping_job_for, listener_heartbeat_due,
};
use crate::keeper::{
    RECEIPTS_MAX_AGE_MS, RECEIPTS_MAX_TOTAL, RECEIPTS_PER_GOAL_CAP, project_receipt_summary,
    prune_receipts, receipt_order_key,
};
use crate::validation::{
    NativeGoalError, PlanRequestError, clamp_ledger_limit, extract_plan_field,
    parse_document_revision, parse_plan_action_request, validate_native_goal_action,
    validate_session_query,
};

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn cli_parsing_ownership_and_exit_codes() {
    assert_eq!(EXIT_OWNER_AHEAD, 75);
    assert_eq!(EXIT_CLOSED, 76);
    assert_eq!(owner_of("a1:ship:01"), "a1");
    assert_eq!(owner_of("plain"), "plain");

    let ask = parse_argv(&args(&[
        "checkpoint",
        "a1:ship:01",
        "4",
        r#"{"progress":"done"}"#,
    ]))
    .unwrap();
    assert_eq!(ask.about(), About::Plan("a1:ship:01"));
    assert!(matches!(ask, Ask::Act { revision: 4, .. }));

    let create = parse_argv(&args(&["goal", "vera", "ship", "Ship", "[]", "{}"])).unwrap();
    assert_eq!(create.about(), About::Session("vera"));
    assert!(matches!(create, Ask::Create { goal: Some(_), .. }));

    let bk = parse_argv(&args(&["bookkeeping", "observe", "d1"])).unwrap();
    assert_eq!(bk.about(), About::Nobody);
    assert!(matches!(bk, Ask::NotHere { verb } if verb == "bookkeeping"));

    let bad_empty = parse_argv(&[]).unwrap_err();
    assert_eq!(bad_empty.exit, 2);

    let bad_int = parse_argv(&args(&["checkpoint", "p", "nan", "{}"])).unwrap_err();
    assert_eq!(bad_int.exit, 1);
    assert_eq!(
        strip_tool_prefix(&bad_int.message),
        "invalid literal for int() with base 10: 'nan'"
    );
    assert_eq!(format_refusal("oops"), "agent_tasks: oops");
}

#[test]
fn events_and_bookkeeping_identifiers() {
    assert_eq!(KEEPER_EVENTS_PAGE_LIMIT, 500);
    assert_eq!(bookkeeping_job_id("d-42"), "bookkeeping-d-42");
    assert_eq!(bookkeeping_wake_prefix("d-42"), "bookkeeping-d-42-");
    assert!(is_bookkeeping_job_for("bookkeeping-d-42", "d-42"));
    assert!(!is_bookkeeping_job_for("bookkeeping-d-43", "d-42"));
    assert!(!listener_heartbeat_due(150_000, 100_000));
    assert!(listener_heartbeat_due(160_000, 100_000));
    assert_eq!(clamp_keeper_event_cursor(-5, 10), 0);
    assert_eq!(clamp_keeper_event_cursor(99, 10), 9);
    assert_eq!(clamp_keeper_event_cursor(4, 10), 4);
}

#[test]
fn route_request_validation() {
    assert_eq!(validate_session_query(Some(" hazel ")), Ok("hazel"));
    assert_eq!(validate_session_query(Some("  ")), Err("session required"));
    assert_eq!(validate_session_query(None), Err("session required"));

    let obj = json!({"a": "hello", "b": false, "c": null, "d": 42})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(extract_plan_field(&obj, "a"), "hello");
    assert_eq!(extract_plan_field(&obj, "b"), "");
    assert_eq!(extract_plan_field(&obj, "c"), "");
    assert_eq!(extract_plan_field(&obj, "d"), "42");

    let parsed = parse_plan_action_request(
        br#"{"plan_id":"a:p:1","revision":3,"action":"pause","data":{"reason":"hold"}}"#,
    )
    .unwrap();
    assert_eq!(parsed.plan_id, "a:p:1");
    assert_eq!(parsed.revision, 3);
    assert_eq!(parsed.action, "pause");
    assert_eq!(parsed.data, json!({"reason": "hold"}));

    assert_eq!(
        parse_plan_action_request(b"not-json"),
        Err(PlanRequestError::BadRequest("bad json"))
    );
    assert_eq!(
        parse_plan_action_request(br#"{"plan_id":"a:p:1"}"#),
        Err(PlanRequestError::Conflict("revision required"))
    );

    assert_eq!(parse_document_revision(None), Ok(None));
    assert_eq!(parse_document_revision(Some(" 7 ")), Ok(Some(7)));
    assert!(parse_document_revision(Some("abc")).is_err());

    assert_eq!(clamp_ledger_limit(0), 1);
    assert_eq!(clamp_ledger_limit(9_999), 500);
    assert_eq!(clamp_ledger_limit(50), 50);

    assert_eq!(
        validate_native_goal_action("", "ship", true, "codex", "Codex", true),
        Err(NativeGoalError::BadRequest("session required".into()))
    );
    assert_eq!(
        validate_native_goal_action("s1", "", true, "codex", "Codex", true),
        Err(NativeGoalError::BadRequest("objective required".into()))
    );
    assert_eq!(
        validate_native_goal_action("s1", "ship", true, "claude", "Claude", true),
        Err(NativeGoalError::NotImplemented(
            "Claude has no goal control Clarp can drive yet.".into()
        ))
    );
    assert!(validate_native_goal_action("s1", "ship", true, "codex", "Codex", false).is_err());
    assert!(validate_native_goal_action("s1", "ship", true, "codex", "Codex", true).is_ok());
}

#[test]
fn keeper_receipt_pruning_and_projection() {
    let now_ms = 10 * RECEIPTS_MAX_AGE_MS;
    let mut receipts = BTreeMap::new();
    let mut rows = Vec::new();
    // Add 1 expired receipt + (RECEIPTS_PER_GOAL_CAP + 5) fresh receipts
    rows.push(json!({"receipt_id": "expired", "created_at": 1000}));
    for i in 0..(RECEIPTS_PER_GOAL_CAP + 5) {
        rows.push(json!({
            "receipt_id": format!("r-{i:04}"),
            "created_at": now_ms - 10_000 + i as i64,
        }));
    }
    receipts.insert("p1".to_string(), rows);
    let dropped = prune_receipts(&mut receipts, now_ms);
    assert_eq!(dropped.len(), 6);
    assert!(dropped.contains(&"expired".to_string()));
    assert_eq!(receipts["p1"].len(), RECEIPTS_PER_GOAL_CAP);

    // Also check global cap across 4 goals (4 * 150 = 600 > 500)
    let mut global = BTreeMap::new();
    for g in 0..4 {
        let mut goal_rows = Vec::new();
        for i in 0..150 {
            goal_rows.push(json!({
                "receipt_id": format!("g{g}-r{i:03}"),
                "created_at": now_ms - 1_000_000 + (g * 150 + i) as i64,
            }));
        }
        global.insert(format!("g{g}"), goal_rows);
    }
    let dropped_global = prune_receipts(&mut global, now_ms);
    assert_eq!(dropped_global.len(), 600 - RECEIPTS_MAX_TOTAL);
    let remaining: usize = global.values().map(Vec::len).sum();
    assert_eq!(remaining, RECEIPTS_MAX_TOTAL);

    let full_receipt = json!({
        "receipt_id": "r1",
        "plan_id": "p1",
        "run_id": "run-1",
        "outcome": "updated",
        "reason": "progress",
        "steps": [],
        "model": "gpt-5",
        "input_tokens": 10,
        "output_tokens": 20,
        "duration_ms": 500,
        "error": null,
        "created_at": 12345,
        "internal_only": "hidden"
    });
    assert_eq!(receipt_order_key(&full_receipt), (12345, "r1".to_string()));
    let projected = project_receipt_summary(&full_receipt);
    assert_eq!(projected["run_id"], "run-1");
    assert!(projected.get("internal_only").is_none());
}
