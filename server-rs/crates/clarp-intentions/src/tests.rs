use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::error::ErrorKind;
use crate::model::*;
use crate::ops::*;
use crate::payload::*;
use crate::record::*;
use crate::store::*;
use crate::text::*;

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("clarp-intentions-{label}-{}", crate::id::hex(6)));
        if let Err(err) = std::fs::create_dir_all(&path) {
            panic!("failed creating temp dir {}: {err}", path.display());
        }
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn validates_ids_and_normalizes_canonical_and_legacy_statuses() {
    assert!(valid_id("NF-68"));
    assert!(valid_id("int-a1b2c3"));
    assert!(valid_id("goal:plan-123"));
    assert!(valid_id("item_2.0"));
    assert!(!valid_id(""));
    assert!(!valid_id("../escape"));
    assert!(!valid_id("has/slash"));

    assert_eq!(normalize_status("captured"), "captured");
    assert_eq!(normalize_status("OPEN"), "captured");
    assert_eq!(normalize_status("unknown-status"), "captured");
    assert_eq!(normalize_status("triaged"), "triaged");
    assert_eq!(normalize_status("ACTIVE"), "active");
    assert_eq!(normalize_status("PARTIAL"), "active");
    assert_eq!(normalize_status("VERIFY"), "verify");
    assert_eq!(normalize_status("BLOCKED"), "blocked");
    assert_eq!(normalize_status("DONE"), "done");
    assert_eq!(normalize_status("ANSWERED"), "done");
    assert_eq!(normalize_status("CLOSED_SUPERSEDED"), "closed");
}

#[test]
fn lifecycle_status_history_immutable_prompts_and_evidence_gate() {
    let mut records = Vec::new();
    let t0 = 1_764_930_000_000_i64;
    let id = "int-nav-1".to_string();
    let create_req = UpsertIntentionRequest {
        title: Some("Fix Settings navigation bug".to_string()),
        status: Some("captured".to_string()),
        owner_session: Some("builder-agent".to_string()),
        owner_name: Some("Builder Agent".to_string()),
        prompt_entries: Some(vec![PromptEntry {
            id: "pe-nav-1".to_string(),
            text: "Fix Settings navigation bug".to_string(),
            session: "builder-agent".to_string(),
            timestamp_ms: t0,
            message_id: "msg-nav-1".to_string(),
        }]),
        source_prompts: Some(vec!["Fix Settings navigation bug".to_string()]),
        actor: Some("intentions-janitor".to_string()),
        note: Some("Captured from user message".to_string()),
        ..UpsertIntentionRequest::default()
    };
    let Ok(_) = apply_upsert_record(&mut records, &id, create_req, t0) else {
        panic!("create should succeed");
    };
    let original_prompt_id = records[0].prompt_entries[0].id.clone();

    // Attempt to overwrite/clear prompt_entries and source_prompts via PUT: originals MUST survive.
    let triage_req = UpsertIntentionRequest {
        status: Some("triaged".to_string()),
        linked_plan_id: Some("plan-nav".to_string()),
        prompt_entries: Some(vec![PromptEntry {
            id: original_prompt_id.clone(),
            text: "TAMPERED TEXT".to_string(),
            session: "builder-agent".to_string(),
            timestamp_ms: t0 + 10_000,
            message_id: "msg-nav-1".to_string(),
        }]),
        source_prompts: Some(vec!["Follow-up detail".to_string()]),
        actor: Some("agent:builder-agent".to_string()),
        note: Some("Triaged and linked plan".to_string()),
        ..UpsertIntentionRequest::default()
    };
    let Ok(_) = apply_upsert_record(&mut records, &id, triage_req, t0 + 10_000) else {
        panic!("triage update should succeed");
    };
    assert_eq!(records[0].status, "triaged");
    assert_eq!(records[0].status_history.len(), 2);
    assert_eq!(records[0].status_history[1].status, "triaged");
    assert_eq!(records[0].status_history[1].actor, "agent:builder-agent");
    assert_eq!(
        records[0].prompt_entries[0].text,
        "Fix Settings navigation bug"
    );
    assert_eq!(records[0].prompt_entries.len(), 2);
    assert_eq!(records[0].prompt_entries[1].text, "Follow-up detail");

    // Evidence gate: marking done WITHOUT evidence MUST fail with 400.
    let bad_done = UpsertIntentionRequest {
        status: Some("done".to_string()),
        actor: Some("agent:builder-agent".to_string()),
        ..UpsertIntentionRequest::default()
    };
    let Err(err) = apply_upsert_record(&mut records, &id, bad_done, t0 + 20_000) else {
        panic!("marking done without evidence should be rejected");
    };
    assert_eq!(err.kind(), ErrorKind::BadRequest);
    assert!(
        err.message()
            .contains("Cannot mark intention done without attached evidence")
    );
    assert_eq!(records[0].status, "triaged");
    assert_eq!(records[0].status_history.len(), 2);

    // Evidence gate: marking done WITH evidence succeeds.
    let good_done = UpsertIntentionRequest {
        status: Some("done".to_string()),
        evidence: Some(vec![IntentionEvidence {
            kind: "commit".to_string(),
            label: "abc1234".to_string(),
            target: "https://github.com/Maxteabag/clarp-ios/commit/abc1234".to_string(),
        }]),
        actor: Some("agent:builder-agent".to_string()),
        note: Some("Verified on simulator".to_string()),
        ..UpsertIntentionRequest::default()
    };
    let Ok(_) = apply_upsert_record(&mut records, &id, good_done, t0 + 30_000) else {
        panic!("marking done with evidence should succeed");
    };
    assert_eq!(records[0].status, "done");
    assert_eq!(records[0].evidence.len(), 1);
    assert_eq!(records[0].status_history.len(), 3);
    assert_eq!(records[0].status_history[2].status, "done");

    // Explicit force_without_evidence override is allowed on a fresh intention.
    let force_req = UpsertIntentionRequest {
        title: Some("Quick verbal question".to_string()),
        status: Some("done".to_string()),
        force_without_evidence: Some(true),
        actor: Some("owner".to_string()),
        ..UpsertIntentionRequest::default()
    };
    let Ok(_) = apply_upsert_record(&mut records, "int-force-1", force_req, t0 + 40_000) else {
        panic!("force_without_evidence should allow done without evidence");
    };
    assert_eq!(records[1].status, "done");
    assert!(records[1].evidence.is_empty());
}

#[test]
fn never_fabricates_progress_from_status() {
    for status in [
        "captured", "triaged", "active", "verify", "blocked", "closed",
    ] {
        assert_eq!(
            compute_progress(status, 0, 0, None, false),
            None,
            "status '{status}' must not fabricate progress when total_steps == 0"
        );
    }
    // Done without evidence has no fabricated progress unless steps/explicit progress exist.
    assert_eq!(compute_progress("done", 0, 0, None, false), None);
    // Done WITH evidence is 1.0.
    assert_eq!(compute_progress("done", 0, 0, None, true), Some(1.0));
    // Real steps yield real ratio (including 0/4 = 0.0).
    assert_eq!(compute_progress("active", 0, 4, None, false), Some(0.0));
    assert_eq!(compute_progress("active", 2, 4, None, false), Some(0.5));
    // Explicit recorded progress is respected and clamped.
    assert_eq!(
        compute_progress("active", 0, 0, Some(0.42), false),
        Some(0.42)
    );
    assert_eq!(
        compute_progress("active", 0, 0, Some(1.8), false),
        Some(1.0)
    );
}

#[test]
fn separates_tracked_items_from_uncaptured_activity_and_computes_accurate_summary() {
    let now_ms = 1_764_930_500_000_i64;
    let tracked = vec![
        TrackedIntentionRecord {
            id: "int-linked".to_string(),
            title: "Linked intention".to_string(),
            status: "active".to_string(),
            owner_session: "builder-agent".to_string(),
            owner_name: "Builder Agent".to_string(),
            linked_plan_id: "plan-1".to_string(),
            created_at: now_ms - 10_000,
            updated_at: now_ms - 5_000,
            ..TrackedIntentionRecord::default()
        },
        TrackedIntentionRecord {
            id: "int-captured".to_string(),
            title: "Freshly captured demand".to_string(),
            status: "captured".to_string(),
            owner_session: "builder-agent".to_string(),
            created_at: now_ms - 2_000,
            updated_at: now_ms - 2_000,
            ..TrackedIntentionRecord::default()
        },
        TrackedIntentionRecord {
            id: "int-blocked".to_string(),
            title: "Waiting on user".to_string(),
            status: "blocked".to_string(),
            owner_session: "builder-agent".to_string(),
            created_at: now_ms - 3_000,
            updated_at: now_ms - 3_000,
            ..TrackedIntentionRecord::default()
        },
        TrackedIntentionRecord {
            id: "int-verify".to_string(),
            title: "Ready to verify".to_string(),
            status: "verify".to_string(),
            owner_session: "builder-agent".to_string(),
            created_at: now_ms - 4_000,
            updated_at: now_ms - 4_000,
            ..TrackedIntentionRecord::default()
        },
    ];

    let mut live_goals = BTreeMap::new();
    live_goals.insert(
        "plan-1".to_string(),
        LiveGoalInfo {
            plan_id: "plan-1".to_string(),
            title: "Linked goal".to_string(),
            status: "active".to_string(),
            completed_steps: 3,
            total_steps: 4,
            checkpoint: "In progress: Wire Host".to_string(),
            created_at: now_ms - 10_000,
            updated_at: now_ms - 1_000,
            owner_session: "builder-agent".to_string(),
            owner_name: "Builder Agent".to_string(),
            worker_sessions: vec!["nf68-intentions-entity".to_string()],
            live_state: "working".to_string(),
        },
    );
    live_goals.insert(
        "plan-unlinked".to_string(),
        LiveGoalInfo {
            plan_id: "plan-unlinked".to_string(),
            title: "Unlinked live goal".to_string(),
            status: "active".to_string(),
            completed_steps: 0,
            total_steps: 0,
            checkpoint: String::new(),
            created_at: now_ms - 5_000,
            updated_at: now_ms - 500,
            owner_session: "chopin".to_string(),
            owner_name: "Chopin".to_string(),
            worker_sessions: Vec::new(),
            live_state: "working".to_string(),
        },
    );

    let payload = assemble_payload(
        tracked,
        &HashMap::new(),
        &HashMap::new(),
        live_goals,
        now_ms,
    );

    // `items` contains ONLY tracked entities (4); unlinked live goal stays in `uncaptured_activity` (1).
    assert_eq!(payload.items.len(), 4);
    assert!(payload.items.iter().all(|i| i.source == "tracked"));
    assert_eq!(payload.uncaptured_activity.len(), 1);
    assert_eq!(payload.uncaptured_activity[0].source, "projected");
    assert_eq!(
        payload.uncaptured_activity[0].linked_plan_id,
        "plan-unlinked"
    );
    assert_eq!(payload.uncaptured_activity[0].progress, None);

    // Linked intention was enriched with real steps, checkpoint, and workers from `plan-1`.
    let Some(linked) = payload.items.iter().find(|i| i.id == "int-linked") else {
        panic!("expected int-linked in items");
    };
    assert_eq!(linked.completed_steps, 3);
    assert_eq!(linked.total_steps, 4);
    assert_eq!(linked.progress, Some(0.75));
    assert_eq!(linked.checkpoint, "In progress: Wire Host");
    assert_eq!(linked.worker_sessions, vec!["nf68-intentions-entity"]);

    // Captured / blocked / verify without steps have progress == None (serialized as JSON null).
    let Some(captured) = payload.items.iter().find(|i| i.id == "int-captured") else {
        panic!("expected int-captured in items");
    };
    assert_eq!(captured.progress, None);
    let serialized = json!(captured);
    assert_eq!(serialized.get("progress"), Some(&Value::Null));

    // Summary counts: attention = blocked + verify ONLY (never captured!), in_flight = triaged + active.
    assert_eq!(payload.summary.total, 4);
    assert_eq!(payload.summary.captured, 1);
    assert_eq!(payload.summary.triaged, 0);
    assert_eq!(payload.summary.active, 1);
    assert_eq!(payload.summary.verify, 1);
    assert_eq!(payload.summary.blocked, 1);
    assert_eq!(payload.summary.done, 0);
    assert_eq!(payload.summary.closed, 0);
    assert_eq!(payload.summary.in_flight, 1);
    assert_eq!(payload.summary.attention, 2);
    assert_eq!(payload.summary.uncaptured_count, 1);
}

#[test]
fn merges_fragment_intentions_into_target_and_closes_source() {
    let now_ms = 1_764_930_900_000_i64;
    let mut records = vec![
        TrackedIntentionRecord {
            id: "int-target".to_string(),
            title: "Build intentions backend".to_string(),
            status: "active".to_string(),
            source_prompts: vec!["Build intentions backend".to_string()],
            prompt_entries: vec![PromptEntry {
                id: "pe-1".to_string(),
                text: "Build intentions backend".to_string(),
                session: "builder-agent".to_string(),
                timestamp_ms: now_ms - 50_000,
                message_id: "m-1".to_string(),
            }],
            status_history: vec![StatusHistoryEntry {
                status: "active".to_string(),
                at_ms: now_ms - 50_000,
                actor: "host-ingress".to_string(),
                note: String::new(),
            }],
            owner_session: "builder-agent".to_string(),
            worker_sessions: vec!["nf68".to_string()],
            evidence: vec![IntentionEvidence {
                kind: "commit".to_string(),
                label: "1111111".to_string(),
                target: "c1".to_string(),
            }],
            created_at: now_ms - 50_000,
            updated_at: now_ms - 40_000,
            ..TrackedIntentionRecord::default()
        },
        TrackedIntentionRecord {
            id: "int-fragment".to_string(),
            title: "Also add merge endpoint".to_string(),
            status: "captured".to_string(),
            source_prompts: vec!["Also add merge endpoint".to_string()],
            prompt_entries: vec![PromptEntry {
                id: "pe-2".to_string(),
                text: "Also add merge endpoint".to_string(),
                session: "builder-agent".to_string(),
                timestamp_ms: now_ms - 10_000,
                message_id: "m-2".to_string(),
            }],
            status_history: vec![StatusHistoryEntry {
                status: "captured".to_string(),
                at_ms: now_ms - 10_000,
                actor: "host-ingress".to_string(),
                note: String::new(),
            }],
            owner_session: "builder-agent".to_string(),
            worker_sessions: vec!["nf69".to_string()],
            evidence: vec![IntentionEvidence {
                kind: "pr".to_string(),
                label: "#1032".to_string(),
                target: "p1".to_string(),
            }],
            linked_plan_id: "plan-99".to_string(),
            created_at: now_ms - 10_000,
            updated_at: now_ms - 10_000,
            ..TrackedIntentionRecord::default()
        },
    ];

    // Self-merge is rejected.
    let self_merge = MergeIntentionsRequest {
        source_id: "int-target".to_string(),
        target_id: "int-target".to_string(),
        actor: Some("agent:builder-agent".to_string()),
        note: None,
    };
    assert!(apply_merge_records(&mut records, &self_merge, now_ms).is_err());

    // Merging fragment into target consolidates prompts, evidence, workers, plan, and closes source.
    let merge_req = MergeIntentionsRequest {
        source_id: "int-fragment".to_string(),
        target_id: "int-target".to_string(),
        actor: Some("agent:builder-agent".to_string()),
        note: None,
    };
    let Ok(merged_id) = apply_merge_records(&mut records, &merge_req, now_ms) else {
        panic!("merge should succeed");
    };
    assert_eq!(merged_id, "int-target");
    assert_eq!(records[0].prompt_entries.len(), 2);
    assert_eq!(records[0].source_prompts.len(), 2);
    assert_eq!(records[0].evidence.len(), 2);
    assert_eq!(records[0].worker_sessions, vec!["nf68", "nf69"]);
    assert_eq!(records[0].linked_plan_id, "plan-99");
    assert_eq!(records[0].status_history.len(), 2);
    assert_eq!(records[1].status, "closed");
    assert_eq!(records[1].superseded_by.as_deref(), Some("int-target"));
    assert_eq!(records[1].status_history.len(), 2);
}

#[test]
fn promotes_uncaptured_live_goal_into_tracked_intention_idempotently() {
    let now_ms = 1_764_931_000_000_i64;
    let mut records = Vec::new();
    let live_goal = LiveGoalInfo {
        plan_id: "plan-77".to_string(),
        title: "Ship NF-68 Host changes".to_string(),
        status: "active".to_string(),
        completed_steps: 1,
        total_steps: 3,
        checkpoint: "In progress: Unit tests".to_string(),
        created_at: now_ms - 20_000,
        updated_at: now_ms - 5_000,
        owner_session: "builder-agent".to_string(),
        owner_name: "Builder Agent".to_string(),
        worker_sessions: vec!["nf68-intentions-entity".to_string()],
        live_state: "working".to_string(),
    };
    let req = PromoteIntentionRequest {
        projected_id: "goal:plan-77".to_string(),
        source_prompt: Some("Track the NF-68 Host work".to_string()),
        actor: Some("owner".to_string()),
        ..PromoteIntentionRequest::default()
    };
    let Ok(promoted_id) = apply_promote_record(&mut records, &req, Some(&live_goal), now_ms) else {
        panic!("promote should succeed");
    };
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, promoted_id);
    assert_eq!(records[0].title, "Ship NF-68 Host changes");
    assert_eq!(records[0].status, "active");
    assert_eq!(records[0].linked_plan_id, "plan-77");
    assert_eq!(records[0].completed_steps, 1);
    assert_eq!(records[0].total_steps, 3);
    assert_eq!(records[0].progress, None);
    assert!(records[0].evidence.is_empty());
    assert_eq!(records[0].prompt_entries.len(), 1);

    // Promoting the same plan again is idempotent and returns the same intention ID.
    let Ok(second_id) = apply_promote_record(&mut records, &req, Some(&live_goal), now_ms + 100)
    else {
        panic!("idempotent promote should succeed");
    };
    assert_eq!(second_id, promoted_id);
    assert_eq!(records.len(), 1);

    // After promotion, assembling payload moves plan-77 out of uncaptured_activity into items.
    let mut live_map = BTreeMap::new();
    live_map.insert("plan-77".to_string(), live_goal);
    let payload = assemble_payload(records, &HashMap::new(), &HashMap::new(), live_map, now_ms);
    assert_eq!(payload.items.len(), 1);
    assert_eq!(payload.items[0].source, "tracked");
    assert!(payload.uncaptured_activity.is_empty());
    assert_eq!(payload.summary.uncaptured_count, 0);
}

#[test]
fn does_not_silently_auto_seed_from_issue_register_file() {
    let dir = TestDir::new("no-autoseed");
    let seed_path = dir.path().join("issue_register.json");
    if let Err(err) = std::fs::write(
        &seed_path,
        br#"[{"id":"NF-99","title":"Phantom seed","status":"OPEN"}]"#,
    ) {
        panic!("failed writing seed fixture: {err}");
    }
    let loaded = load_tracked_records(dir.path(), 1_764_930_000_000);
    assert!(
        loaded.is_empty(),
        "fresh Host must not auto-seed phantom items from issue_register.json"
    );
}

#[test]
fn imports_issue_register_seed_format_with_evidence_explicitly() {
    let raw = br#"[
            {
                "id": "NF-65",
                "title": "Custom dashboards as a menu item",
                "status": "OPEN",
                "prompts": ["P142"],
                "evidence_or_next_action": "Shipped Host Maxteabag/clarp#1028 and iOS branch feat/intentions-tab.",
                "owner": "Builder Agent (lead; delegate to helper)"
            },
            {
                "id": "NF-66",
                "title": "Intentions menu item",
                "status": "ACTIVE",
                "prompts": ["P143"],
                "evidence_or_next_action": "Build unified Intentions tab fed by Host goals.",
                "owner": "Builder Agent"
            }
        ]"#;
    let Ok(parsed) = parse_import_payload(raw, 1_760_000_000_000) else {
        panic!("seed import should parse");
    };
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].id, "NF-65");
    assert_eq!(parsed[0].status, "captured");
    assert_eq!(parsed[0].progress, None);
    assert_eq!(parsed[0].owner_session, "builder-agent");
    assert_eq!(parsed[0].owner_name, "Builder Agent");
    assert_eq!(parsed[0].source_prompts, vec!["P142"]);
    assert_eq!(parsed[0].prompt_entries.len(), 1);
    assert!(
        parsed[0]
            .evidence
            .iter()
            .any(|e| e.kind == "pr" && e.target.contains("Maxteabag/clarp/pull/1028"))
    );
    assert!(
        parsed[0]
            .evidence
            .iter()
            .any(|e| e.kind == "branch" && e.label == "feat/intentions-tab")
    );
    assert_eq!(parsed[1].status, "active");
    assert_eq!(parsed[1].progress, None);
}

#[test]
fn delete_record_removes_tracked_intention_cleanly() {
    let mut records = vec![
        TrackedIntentionRecord {
            id: "int-keep11".to_string(),
            title: "Keep me".to_string(),
            status: "captured".to_string(),
            ..TrackedIntentionRecord::default()
        },
        TrackedIntentionRecord {
            id: "int-f4efb93b52a2".to_string(),
            title: "huh".to_string(),
            status: "captured".to_string(),
            ..TrackedIntentionRecord::default()
        },
    ];

    let Ok(removed) = delete_record(&mut records, "INT-F4EFB93B52A2") else {
        panic!("expected case-insensitive delete to succeed");
    };
    assert_eq!(removed, "int-f4efb93b52a2");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, "int-keep11");

    let Err(missing) = delete_record(&mut records, "int-f4efb93b52a2") else {
        panic!("deleting already-removed intention should return NOT_FOUND");
    };
    assert_eq!(missing.kind(), ErrorKind::NotFound);

    let Err(invalid) = delete_record(&mut records, "../bad") else {
        panic!("invalid id should return BAD_REQUEST");
    };
    assert_eq!(invalid.kind(), ErrorKind::BadRequest);
}

#[test]
fn legacy_items_and_question_metadata_round_trip_without_weakening_tasks() {
    assert_eq!(TrackedIntentionRecord::default().kind, "task");
    let dir = TestDir::new("qa");
    std::fs::write(
        dir.path().join(ITEMS_FILE),
        r#"{"items":[{"id":"legacy","title":"Ship"}]}"#,
    )
    .unwrap();
    let mut records = load_tracked_records(dir.path(), 10);
    assert_eq!(records[0].kind, "task");
    let legacy = json!(records[0]);
    for field in ["answer", "answered_at", "answer_message_id"] {
        assert!(legacy.get(field).is_none());
    }
    let request = |body| serde_json::from_value(body).unwrap();
    for body in [
        json!({"status":"done","answer":"yes"}),
        json!({"kind":"other"}),
        json!({"kind":"question","status":"verified_done","answer":"  ","force_without_evidence":true}),
    ] {
        let before = records.clone();
        assert!(apply_upsert_record(&mut records, "legacy", request(body), 11).is_err());
        assert_eq!(before, records);
    }
    apply_upsert_record(&mut records,"q",request(json!({
        "title":"Why?", "kind":" Question ", "status":"verified_done","answer":" Because. ","answer_message_id":"m1"
    })),12).unwrap();
    apply_upsert_record(&mut records, "q", request(json!({"summary":"updated"})), 13).unwrap();
    assert_eq!(records[1].answered_at, Some(12));
    assert_eq!(records[1].answer, "Because.");
    assert_eq!(records[1].kind, "question");
    assert_eq!(records[1].answer_message_id, "m1");
    apply_upsert_record(
        &mut records,
        "legacy",
        request(json!({
            "kind":"question","status":"done","evidence":[{"label":"Yes"}]
        })),
        14,
    )
    .unwrap();
    assert_eq!(records[0].answered_at, Some(14));
    save_tracked_records(dir.path(), &records).unwrap();
    assert_eq!(load_tracked_records(dir.path(), 20), records);
}

#[test]
fn a_note_is_kept_when_the_status_stays_as_it_was() {
    let request = |body| serde_json::from_value(body).unwrap();
    let mut records = Vec::new();
    for (at_ms, body) in [
        (1, json!({"title":"Ship it", "status":"active"})),
        (2, json!({"note":" CI is red ", "actor":"hygiene"})),
        (3, json!({"status":"active", "note":"CI is green"})),
        // Nothing said, and the status as it was: nothing to tell.
        (4, json!({"summary":"Ship the fix", "note":"  "})),
        (5, json!({"status":"done", "force_without_evidence":true})),
        (
            6,
            json!({"title":"Ship it now", "force_without_evidence":true}),
        ),
    ] {
        apply_upsert_record(&mut records, "ship", request(body), at_ms).unwrap();
    }
    let told: Vec<_> = records[0]
        .status_history
        .iter()
        .map(|told| (told.at_ms, &*told.status, &*told.actor, &*told.note))
        .collect();
    let forced = "Marked done without evidence (explicit override)";
    assert_eq!(
        told,
        [
            (1, "active", "api", ""),
            (2, "active", "hygiene", "CI is red"),
            (3, "active", "api", "CI is green"),
            (5, "done", "api", forced),
        ]
    );
}

#[test]
fn quick_chat_retries_and_delivery_windows() {
    use crate::quick_chat::{capture, link};
    let mut records = Vec::new();
    assert!(capture(&mut records, "   ", "", 0).is_none());
    let id = capture(&mut records, " Når starter vi ", "a", 1).unwrap();
    assert_eq!(records[0].kind, "question");
    assert_eq!(
        capture(&mut records, "når  starter VI", "b", 600_001).unwrap(),
        id
    );
    assert_eq!(capture(&mut records, "Edited", "b", 600_002).unwrap(), id);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].prompt_entries[1].message_id, "b");
    assert_ne!(capture(&mut records, "Edited", "c", 1_200_003).unwrap(), id);
    assert_eq!(records[1].kind, "task");
    assert_eq!(
        link(&mut records, "Edited", "a", 1_200_004, "ada", "Ada").unwrap(),
        id
    );
    assert_eq!(records[0].status, "active");
    assert!(records[0].summary.is_empty());
    assert_eq!(records[0].owner_name, "Ada");
    assert!(
        link(
            &mut records,
            "Edited",
            "c",
            1_200_003 + 86_400_001,
            "ben",
            "Ben"
        )
        .is_none()
    );
    records[1].status = "closed".into();
    assert!(link(&mut records, "Edited", "c", 1_200_005, "ben", "Ben").is_none());
    assert_eq!(records[0].owner_session, "ada");
}

#[test]
fn live_receipts_are_bounded_and_only_for_open_work() {
    let mut meta = LiveMemberMeta {
        session: "a".into(),
        owner_name: "Ada".into(),
        worker_sessions: vec![],
        live_state: "idle".into(),
        active_workers: vec![],
        active_jobs: vec![],
    };
    let view = |meta: &LiveMemberMeta, status: &str, checkpoint: &str| {
        let tracked = TrackedIntentionRecord {
            owner_session: "a".into(),
            status: status.into(),
            checkpoint: checkpoint.into(),
            ..Default::default()
        };
        assemble_payload(
            vec![tracked],
            &HashMap::from([("a".into(), meta.clone())]),
            &HashMap::new(),
            BTreeMap::new(),
            1,
        )
        .items
        .remove(0)
    };
    let idle = json!(view(&meta, "active", ""));
    for key in [
        "live_summary",
        "active_workers",
        "active_jobs",
        "source_kind",
    ] {
        assert!(idle.get(key).is_none());
    }
    assert_eq!(view(&meta, "active", "Next step").live_summary, "Next step");
    meta.live_state = "working".into();
    assert_eq!(view(&meta, "active", "").live_summary, "Working now");
    meta.active_workers = vec![
        IntentionLiveWorker {
            session: "h".into(),
            name: "Helper".into(),
            state: "running".into(),
            summary: "Reading".into()
        };
        7
    ];
    assert!(
        view(&meta, "active", "")
            .live_summary
            .contains("6 helpers: Helper")
    );
    meta.active_jobs = vec![
        IntentionLiveJob {
            id: "j".into(),
            label: "Build".into(),
            state: "running".into(),
            progress: "50%".into()
        };
        8
    ];
    let active = view(&meta, "active", "Step");
    assert_eq!(active.live_summary, "Running: Build");
    assert_eq!(
        (active.active_workers.len(), active.active_jobs.len()),
        (6, 6)
    );
    for status in ["done", "verified_done", "closed"] {
        let finished = view(&meta, status, "Step");
        assert!(
            finished.active_workers.is_empty()
                && finished.active_jobs.is_empty()
                && finished.live_summary.is_empty()
        );
    }
}

#[test]
fn questions_keep_explicit_links_without_inheriting_owner_activity() {
    let meta = LiveMemberMeta {
        session: "a".into(),
        owner_name: "Ada".into(),
        worker_sessions: vec!["other".into()],
        live_state: "working".into(),
        active_workers: vec![IntentionLiveWorker {
            session: "other".into(),
            name: "Helper".into(),
            state: "running".into(),
            summary: String::new(),
        }],
        active_jobs: vec![IntentionLiveJob {
            id: "j".into(),
            label: "Compile".into(),
            state: "running".into(),
            progress: String::new(),
        }],
    };
    let goal = LiveGoalInfo {
        plan_id: "plan".into(),
        title: "Read the manuscript".into(),
        status: "active".into(),
        completed_steps: 1,
        total_steps: 2,
        checkpoint: String::new(),
        created_at: 1,
        updated_at: 2,
        owner_session: meta.session.clone(),
        owner_name: meta.owner_name.clone(),
        worker_sessions: meta.worker_sessions.clone(),
        live_state: meta.live_state.clone(),
    };
    for workers in [vec![], vec![String::from("reader")]] {
        let question = TrackedIntentionRecord {
            kind: "question".into(),
            owner_session: "a".into(),
            linked_plan_id: goal.plan_id.clone(),
            worker_sessions: workers.clone(),
            ..Default::default()
        };
        let item = assemble_payload(
            vec![question],
            &HashMap::from([("a".into(), meta.clone())]),
            &HashMap::new(),
            BTreeMap::from([(goal.plan_id.clone(), goal.clone())]),
            2,
        )
        .items
        .remove(0);
        assert_eq!(item.owner_name, "Ada");
        assert_eq!(item.completed_steps, 1);
        assert_eq!(item.worker_sessions, workers);
        assert_eq!(item.live_state, "idle");
        assert!(
            item.active_jobs.is_empty()
                && item.active_workers.is_empty()
                && item.live_summary.is_empty()
        );
    }
}
