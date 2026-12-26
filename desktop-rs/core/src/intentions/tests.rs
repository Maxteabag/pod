use super::*;
use serde_json::json;

#[test]
fn status_normalization_handles_canonical_and_legacy_values() {
    assert_eq!(IntentionStatus::parse("captured"), IntentionStatus::Captured);
    assert_eq!(IntentionStatus::parse("OPEN"), IntentionStatus::Captured);
    assert_eq!(IntentionStatus::parse("triaged"), IntentionStatus::Triaged);
    assert_eq!(IntentionStatus::parse("planned"), IntentionStatus::Triaged);
    assert_eq!(IntentionStatus::parse("in_progress"), IntentionStatus::Active);
    assert_eq!(IntentionStatus::parse("working"), IntentionStatus::Active);
    assert_eq!(IntentionStatus::parse("review"), IntentionStatus::Verify);
    assert_eq!(IntentionStatus::parse("usage_limited"), IntentionStatus::Blocked);
    for (raw, status) in [
        ("waiting_on_you", IntentionStatus::WaitingOnYou),
        ("possibly_dropped", IntentionStatus::PossiblyDropped),
        ("blocked", IntentionStatus::Blocked),
    ] {
        assert_eq!(IntentionStatus::parse(raw), status);
        assert_eq!(status.as_str(), raw, "it goes back to the Host under its own name");
    }
    assert_eq!(IntentionStatus::parse("completed"), IntentionStatus::Done);
    assert_eq!(IntentionStatus::parse("closed_superseded"), IntentionStatus::Closed);
    assert_eq!(IntentionStatus::parse("dismissed"), IntentionStatus::Dismissed);
    assert_eq!(IntentionStatus::parse("something_unknown"), IntentionStatus::Captured);
}

#[test]
fn filter_tabs_match_active_all_done_and_needs_check() {
    let mk = |status: IntentionStatus| IntentionItem {
        id: status.as_str().into(),
        status,
        ..IntentionItem::default()
    };
    let captured = mk(IntentionStatus::Captured);
    let active = mk(IntentionStatus::Active);
    let blocked = mk(IntentionStatus::Blocked);
    let verify = mk(IntentionStatus::Verify);
    let done = mk(IntentionStatus::Done);
    let closed = mk(IntentionStatus::Closed);
    let dismissed = mk(IntentionStatus::Dismissed);

    assert!(IntentionFilter::Active.matches(&captured));
    assert!(IntentionFilter::Active.matches(&active));
    assert!(IntentionFilter::Active.matches(&blocked));
    assert!(!IntentionFilter::Active.matches(&done));
    assert!(!IntentionFilter::Active.matches(&closed));
    assert!(!IntentionFilter::Active.matches(&dismissed));

    assert!(IntentionFilter::Blocked.matches(&blocked));
    assert!(!IntentionFilter::Blocked.matches(&verify));
    let mut q = mk(IntentionStatus::Active);
    q.question = true;
    assert!(IntentionFilter::Unanswered.matches(&q));
    q.answer = "Yes".into();
    assert!(!IntentionFilter::Unanswered.matches(&q));
    assert!(IntentionFilter::NeedsCheck.matches(&blocked));
    assert!(IntentionFilter::NeedsCheck.matches(&verify));
    assert!(!IntentionFilter::NeedsCheck.matches(&captured));
    assert!(!IntentionFilter::NeedsCheck.matches(&active));

    assert!(IntentionFilter::Done.matches(&done));
    assert!(IntentionFilter::Done.matches(&closed));
    assert!(IntentionFilter::Done.matches(&dismissed));
    assert!(!IntentionFilter::Done.matches(&active));

    for item in [&captured, &active, &blocked, &done, &closed, &dismissed] {
        assert!(IntentionFilter::All.matches(item));
    }
}

#[test]
fn what_waits_or_may_be_dropped_needs_attention_and_is_not_blocked() {
    let payload = parse_payload(json!({
        "items": [
            {"id": "w", "status": "waiting_on_you", "updated_at": 3},
            {"id": "d", "status": "possibly_dropped", "updated_at": 2},
            {"id": "b", "status": "blocked", "updated_at": 1},
            {"id": "v", "status": "verify", "updated_at": 9},
        ],
        // The Host counts the first three as blocked.
        "summary": {"total": 4, "blocked": 3, "verify": 1, "attention": 4},
    }).as_object().unwrap());
    let ids = |filter: IntentionFilter| -> Vec<&str> {
        payload.items.iter().filter(|i| filter.matches(i)).map(|i| i.id.as_str()).collect()
    };
    assert_eq!(ids(IntentionFilter::Active), ["w", "d", "b", "v"], "the Host ranks the three alike");
    assert_eq!(ids(IntentionFilter::NeedsCheck), ["w", "d", "b", "v"]);
    assert_eq!(ids(IntentionFilter::Blocked), ["b"]);
    let sent = &payload.summary;
    assert_eq!((sent.blocked, sent.waiting_on_you, sent.possibly_dropped), (1, 1, 1));
    assert_eq!((sent.attention, sent.active_open_count()), (4, 4));
    assert_eq!(*sent, IntentionsSummary::compute(&payload.items, 0));
}

#[test]
fn sort_order_matches_host_rank_then_updated_desc_then_id() {
    let mut list = vec![
        IntentionItem { id: "d1".into(), status: IntentionStatus::Done, updated_at: 900, ..Default::default() },
        IntentionItem { id: "a1".into(), status: IntentionStatus::Active, updated_at: 100, ..Default::default() },
        IntentionItem { id: "a2".into(), status: IntentionStatus::Active, updated_at: 500, ..Default::default() },
        IntentionItem { id: "b1".into(), status: IntentionStatus::Blocked, updated_at: 50, ..Default::default() },
        IntentionItem { id: "v1".into(), status: IntentionStatus::Verify, updated_at: 10, ..Default::default() },
    ];
    sort_items(&mut list);
    let ids: Vec<&str> = list.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["b1", "v1", "a2", "a1", "d1"]);
}

#[test]
fn chat_target_prefers_answer_then_latest_linked_prompt_then_owner() {
    let mut item = parse_item(&json!({
        "id": "question", "kind": "question", "owner_session": "owner",
        "answer_message_id": " reply ",
        "prompt_entries": [
            {"text":"first", "message_id":"old", "timestamp_ms":12},
            {"text":"next", "message_id":" target ", "timestamp_ms":12, "session":"source"},
            {"text":"merged", "message_id":"older", "timestamp_ms":10},
            {"text":"unlinked", "message_id":" ", "timestamp_ms":13}
        ]
    })).unwrap();
    let target = |session: &str, id: &str| IntentionChat {
        session: session.into(), message_id: id.into(),
    };
    assert_eq!(item.chat_target(), target("owner", "reply"));
    item.answer_message_id = "  ".into();
    assert_eq!(item.chat_target(), target("source", "target"));
    item.question = false;
    item.prompt_entries.truncate(1);
    assert_eq!(item.chat_target(), target("owner", "old"));
    item.prompt_entries.clear();
    item.source_prompts.push("legacy".into());
    assert_eq!(item.chat_target(), target("owner", ""));
}

#[test]
fn parse_payload_reads_full_host_schema_and_real_progress() {
    let raw = json!({
        "items": [
            {
                "id": "int-101",
                "title": "Ship Intentions on desktop",
                "summary": "Bring desktop-rs to parity",
                "status": "active",
                "source": "tracked",
                "source_prompts": ["Add Intentions to desktop"],
                "prompt_entries": [
                    {"id": "pe-1", "text": "Add Intentions to desktop", "session": "builder-agent", "timestamp_ms": 1700000000000i64, "message_id": "m1"}
                ],
                "status_history": [
                    {"status": "captured", "at_ms": 1700000000000i64, "actor": "host-ingress", "note": ""},
                    {"status": "active", "at_ms": 1700000010000i64, "actor": "agent:builder-agent", "note": "Started"}
                ],
                "owner_session": "builder-agent",
                "owner_name": "Builder",
                "worker_sessions": ["builder-worker-1"],
                "live_state": "working",
                "live_summary": "Running: Build",
                "active_workers": [{"session":"helper"}],
                "active_jobs": [{"id":"build"}, {"id":"deploy"}],
                "completed_steps": 2,
                "total_steps": 4,
                "checkpoint": "Core models done",
                "evidence": [
                    {"kind": "commit", "label": "abc1234", "target": "https://github.com/Maxteabag/clarp/commit/abc1234"}
                ],
                "linked_plan_id": "plan-9",
                "created_at": 1700000000000i64,
                "updated_at": 1700000020000i64
            },
            {
                "id": "int-102",
                "title": "Bare captured item",
                "status": "captured",
                "updated_at": 1700000005000i64
            }
        ],
        "uncaptured_activity": [
            {
                "id": "goal:p1",
                "title": "Unlinked goal",
                "status": "active",
                "source": "projected",
                "owner_session": "mike",
                "owner_name": "Mike",
                "updated_at": 1700000015000i64
            }
        ],
        "updated_at": 1700000099000i64
    });
    let payload = parse_payload(raw.as_object().unwrap());
    assert_eq!(payload.items.len(), 2);
    assert_eq!(payload.uncaptured_activity.len(), 1);
    assert_eq!(payload.items[0].id, "int-101");
    assert_eq!(payload.items[0].effective_progress(), Some(0.5));
    assert!(payload.items[0].is_live_working());
    assert_eq!(payload.items[0].live_summary, "Running: Build");
    assert_eq!(payload.items[0].active_workers, 1);
    assert_eq!(payload.items[0].active_jobs, 2);
    assert_eq!(payload.items[1].active_jobs, 0);
    assert_eq!(IntentionFilter::default().label(), "Open");
    assert_eq!(payload.items[0].all_prompt_entries().len(), 1);
    assert_eq!(payload.items[0].evidence[0].web_url(), Some("https://github.com/Maxteabag/clarp/commit/abc1234"));
    assert_eq!(payload.items[1].effective_progress(), None);
    assert_eq!(payload.summary.total, 2);
    assert_eq!(payload.summary.active, 1);
    assert_eq!(payload.summary.captured, 1);
    assert_eq!(payload.summary.uncaptured_count, 1);
    assert!(payload.items[0].matches_query("builder"));
    assert!(payload.items[0].matches_query("abc1234"));
    assert!(!payload.items[0].matches_query("unrelated"));
}

#[test]
fn detects_host_evidence_required_gate() {
    assert!(is_evidence_required_error(400, r#"{"error":"evidence_required"}"#));
    assert!(is_evidence_required_error(400, "Cannot mark intention done without attached evidence"));
    assert!(!is_evidence_required_error(500, "evidence_required"));
}
