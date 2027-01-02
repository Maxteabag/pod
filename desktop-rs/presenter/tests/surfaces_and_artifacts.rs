use std::collections::{BTreeMap, HashMap};
use chrono::{TimeZone, Utc};
use clarp_core::dashboards::{
    DashboardTone, NativeChartPoint, NativeDashboardAction, NativeDashboardBlock,
    NativeDashboardSection, NativeDashboardSpec, NativeListItem, NativeMetric, NativeProgress,
};
use clarp_core::intentions::{
    IntentionEvidence, IntentionFilter, IntentionItem, IntentionStatus, IntentionsSummary,
};
use clarp_core::json::Object;
use clarp_core::org_client::{
    OrgAuditEntry, OrgSignedBundle,
};
use clarp_core::own_sharing::LeftThere;
use clarp_core::stories::AgentStoryGroup;
use clarp_engine::Hydration;
use clarp_presenter::artifact_panel::{
    PanelRoute, compute_unified_diff, excerpt_around_offset, extract_citations, format_file_size,
    format_html_export_doc, format_steer_prompt, is_image_file_artifact, is_pdf_artifact,
    kind_badge, list_fingerprint, normalize_zoom, panel_route_for_artifact, parse_file_url,
    project_panel_artifacts, step_zoom_value, zoom_label,
};
use clarp_presenter::artifacts::{
    CardHintInput, card_label, countdown, plan_steps_markdown, project_artifact_card,
    project_artifact_detail, project_card_hints, relative_ok,
};
use clarp_presenter::dashboards::{format_number, format_refresh_label, project_native_blocks};
use clarp_presenter::intentions::{IntentionsPresenter, format_relative_stamp, progress_parts};
use clarp_presenter::org::{
    format_role_map, parse_role_map, project_audit_rows, project_bundle,
    short_hash, split_csv,
};
use clarp_presenter::ports::{
    IntentionsDataPort, Presenter, ProcessesDataPort, UpdatesDataPort,
};
use clarp_presenter::processes::{
    OUTPUT_LINES, ProcessTarget, ProcessesPresenter, confirm_stop_message, job_timing,
    log_unavailable_message, processes_shortcut_hints,
    project_process_output, tail_log,
};
use clarp_presenter::updates::{
    UpdatesPresenter, extract_markdown_links, html_markdown, report_cache_key, updates_listed,
};
use serde_json::{Value, json};

// ---- Updates fake & tests ---------------------------------------------------

struct FakeUpdatesPort {
    attention: Vec<Value>,
    jobs: Vec<Value>,
    artifacts: Vec<Value>,
    pending_keys: Vec<(String, String)>,
}

impl UpdatesDataPort for FakeUpdatesPort {
    fn snoozed_decisions(&self) -> &[Value] { &[] }

    fn can_snooze_decision(&self, _: &str) -> bool { false }

    fn is_janitor_session(&self, session: &str) -> bool { session == "keeper" }

    fn decision_agent(&self, session: &str) -> String {
        if session == "rachel" { "Rachel".into() } else { String::new() }
    }

    fn attention_items(&self) -> &[Value] {
        &self.attention
    }
    fn attention_count(&self) -> usize {
        self.attention.len()
    }
    fn background_jobs(&self) -> &[Value] {
        &self.jobs
    }
    fn update_artifacts(&self) -> &[Value] {
        &self.artifacts
    }
    fn story_groups(&self) -> Vec<AgentStoryGroup> {
        Vec::new()
    }
    fn update_action_pending(&self, kind: &str, id: &str) -> bool {
        self.pending_keys.iter().any(|(k, i)| k == kind && i == id)
    }
    fn library_discard_pending(&self, session: &str, id: &str) -> bool {
        self.pending_keys.iter().any(|(s, i)| s == session && i == id)
    }
    fn background_job_progress(&self, job: &Object) -> f64 {
        job.get("progress").and_then(Value::as_f64).unwrap_or(-1.0)
    }
    fn artifact_is_viewable_report(&self, artifact: &Object) -> bool {
        artifact.get("type").and_then(Value::as_str) == Some("document")
    }
    fn updates_loading(&self) -> bool {
        false
    }
    fn updates_error(&self) -> &str {
        ""
    }
}

#[test]
fn only_the_janitors_pending_decision_is_an_update_even_after_live_artifact_patches() {
    let mut port = FakeUpdatesPort {
        attention: vec![json!({"session":"keeper","agent_name":"Maple","decision_id":"d","artifact_id":"a"})],
        jobs: vec![json!({"session":"keeper","status":"running"})],
        artifacts: vec![
            json!({"session":"keeper","type":"question","artifact_id":"a"}),
            json!({"session":"keeper","type":"document","artifact_id":"report"}),
            json!({"session":"someone-else","type":"document","artifact_id":"other"}),
        ],
        pending_keys: vec![],
    };
    let vm = UpdatesPresenter.project((&port, None));
    assert_eq!(vm.attention.len(), 1);
    assert!(vm.jobs.is_empty());
    assert_eq!(vm.artifacts.len(), 1);
    assert_eq!(vm.artifacts[0].id, "other");
    port.attention.clear();
    let done = UpdatesPresenter.project((&port, None));
    assert!(done.attention.is_empty());
    assert_eq!(done.artifacts, vm.artifacts);
}

#[test]
fn updates_presenter_filters_ci_runs_and_projects_armed_delete() {
    clarp_core::i18n::set_current("en");
    let port = FakeUpdatesPort {
        attention: vec![json!({
            "decision_id": "dec-1",
            "title": "Approve deploy",
            "question": "Ship now?",
            "agent_name": "Ada",
            "session": "ada-1",
            "host": "host-a",
            "revision": 3
        })],
        jobs: vec![json!({
            "job_id": "job-1",
            "title": "Build",
            "status": "running",
            "progress": 0.5,
            "can_cancel": true
        }), json!({"job_id": "job-2", "title": "Sync", "status": "cancelled"})],
        artifacts: vec![
            json!({"artifact_id": "doc-1", "type": "document", "title": "Spec", "status": "completed"}),
            json!({"artifact_id": "ci-1", "type": "workflow_run", "status": "completed", "conclusion": "failure"}),
            json!({"artifact_id": "story-1", "type": "story", "title": "New look"}),
            json!({"artifact_id": "dec-art", "type": "decision", "title": "Choice"}),
        ],
        pending_keys: vec![("decision".into(), "dec-1".into())],
    };

    let listed: Vec<String> = updates_listed(&port.artifacts)
        .filter_map(|o| o.get("artifact_id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(listed, vec!["doc-1", "dec-art"]);

    let vm = UpdatesPresenter.project((&port, Some(("doc-1", ""))));
    assert_eq!(vm.attention_count, 1);
    assert!(vm.attention[0].pending);
    assert_eq!(vm.attention[0].meta, "Ada (host-a)");
    assert_eq!((vm.attention[0].title.as_str(), vm.attention[0].question.as_str()), ("Approve deploy", "Ship now?"));
    let repeated = clarp_presenter::updates::project_attention(&port, json!({
        "title": "Ship now?", "question": "Ship now?", "context": "Ship  now?"}).as_object().unwrap());
    assert!(repeated.question.is_empty() && repeated.context.is_empty(), "Updates says each line once");
    assert_eq!(vm.jobs[0].status, "", "the spinner says that it runs");
    assert!(vm.jobs[0].active);
    assert!(vm.jobs[1].cancelled && !vm.jobs[1].failed && !vm.jobs[0].cancelled);
    assert_eq!(vm.artifacts.len(), 2);
    assert_eq!(vm.artifacts[0].kind, "Document");
    assert_eq!(vm.artifacts[0].outcome, "", "a normal result has no label");
    assert!(vm.artifacts[0].can_delete && vm.artifacts[0].confirm_delete);
    assert!(vm.artifacts[0].readable);
    assert!(!vm.artifacts[1].can_delete, "decisions cannot be deleted from Updates");
}

#[test]
fn updates_omit_missing_artifact_outcomes_and_keep_real_statuses() {
    clarp_core::i18n::set_current("en");
    let port = FakeUpdatesPort {
        attention: vec![],
        jobs: vec![],
        artifacts: vec![
            json!({"artifact_id": "a", "type": "document"}),
            json!({"artifact_id": "b", "type": "link", "status": "unknown"}),
            json!({"artifact_id": "c", "type": "plan", "conclusion": "unknown", "status": "active"}),
            json!({"artifact_id": "d", "type": "document", "conclusion": "failure", "status": "completed"}),
        ],
        pending_keys: vec![],
    };
    let vm = UpdatesPresenter.project((&port, None));
    let outcomes: Vec<_> = vm.artifacts.iter().map(|item| item.outcome.as_str()).collect();
    assert_eq!(outcomes, ["", "", "", "Failed"]);
    assert_eq!(vm.artifacts[2].progress, "In progress");
    assert!(vm.artifacts[3].failed);
}

#[test]
fn updates_presenter_names_the_agent_and_never_its_session() {
    let port = FakeUpdatesPort {
        attention: vec![
            json!({"agent_name": "Mike", "session": "mike"}),
            json!({"agent_name": "Mike", "session": "mike-2"}),
            json!({"agent_name": "Mike", "session": "@remote/mike"}),
            json!({"agent_name": "Mike", "session": "@remote/mike", "host": "Office"}),
            json!({"session": "rachel"}),
            json!({"session": "build-7f3a"}),
            json!({"agent_name": "build-7f3a", "session": "build-7f3a"}),
        ],
        jobs: vec![],
        artifacts: vec![],
        pending_keys: vec![],
    };
    let vm = UpdatesPresenter.project((&port, None));
    let labels: Vec<_> = vm.attention.iter().map(|a| a.meta.as_str()).collect();
    assert_eq!(labels, ["Mike", "Mike", "Mike", "Mike (Office)", "Rachel", "", ""]);
}

#[test]
fn native_ui_updates_confirmation_and_pending_state_belong_to_one_host() {
    let mut port = FakeUpdatesPort {
        attention: vec![],
        jobs: vec![],
        artifacts: ["lab", "@remote/lab"].map(|session| {
            json!({"artifact_id":"shared", "type":"native_ui", "session":session})
        }).into(),
        pending_keys: vec![],
    };
    let armed = Some(("shared", "@remote/lab"));
    let vm = UpdatesPresenter.project((&port, armed));
    assert!(vm.artifacts.iter().all(|row| row.readable && row.can_delete));
    assert!(!vm.artifacts[0].confirm_delete && vm.artifacts[1].confirm_delete);
    port.pending_keys.push(("@remote/lab".into(), "shared".into()));
    let vm = UpdatesPresenter.project((&port, armed));
    assert!(!vm.artifacts[0].deleting && vm.artifacts[1].deleting);
    assert!(!vm.artifacts.iter().any(|row| row.confirm_delete));
}

#[test]
fn html_markdown_and_link_extraction_and_cache_key() {
    let html = "<!doctype html><html><head><title>T</title><style>h1{}</style></head><body>\
        <h1>Page</h1><p>Some <b>bold</b> &amp; <a href=\"https://example.com\">a link</a>.</p>\
        <!-- note --><ul><li>one</li><li>two</li></ul><script>alert(1)</script><pre>a  b\n c</pre><img src=\"\"></body></html>";
    let md = html_markdown(html);
    assert_eq!(
        md,
        "# Page\n\nSome **bold** & [a link](https://example.com).\n\n- one\n- two\n\n```\na  b\n c\n```"
    );

    let links = extract_markdown_links(
        "See [one](https://example.com/a), [dup](https://example.com/a), [bad](ftp://x), and [two](http://example.org/b).",
    );
    assert_eq!(links, vec!["https://example.com/a", "http://example.org/b"]);

    let k1 = report_cache_key("a1", false, "# Title\nbody");
    assert_eq!(k1, report_cache_key("a1", false, "# Title\nbody"));
    assert_ne!(k1, report_cache_key("a2", false, "# Title\nbody"));
    assert_ne!(k1, report_cache_key("a1", true, "# Title\nbody"));
    assert_ne!(k1, report_cache_key("a1", false, "# Title\nupdated"));
}

// ---- Processes fake & tests -------------------------------------------------

struct FakeProcessesPort {
    jobs: Vec<Value>,
    details: HashMap<String, Result<Object, String>>,
    outcomes: HashMap<String, String>,
}

impl ProcessesDataPort for FakeProcessesPort {
    fn background_jobs(&self) -> &[Value] {
        &self.jobs
    }
    fn job_detail(&self, job_id: &str) -> Option<&Result<Object, String>> {
        self.details.get(job_id)
    }
    fn agent_processes(&self, _session: &str) -> Option<Object> {
        None
    }
    fn chat_name(&self, session: &str) -> String {
        format!("Chat:{session}")
    }
    fn job_outcome(&self, job_id: &str) -> &str {
        self.outcomes.get(job_id).map(String::as_str).unwrap_or("")
    }
    fn stop_notice(&self, _session: &str) -> String {
        String::new()
    }
}

#[test]
fn processes_tail_timing_log_reasons_and_presenter() {
    clarp_core::i18n::set_current("en");
    let log: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    let (lines, most) = tail_log(&log, 0);
    assert_eq!((lines.len(), lines.last().map(String::as_str), most), (OUTPUT_LINES, Some("line 30"), 30 - OUTPUT_LINES));
    assert_eq!(tail_log(&log, 5).0.last().map(String::as_str), Some("line 25"));
    assert_eq!(tail_log(&log, 1000).0.first().map(String::as_str), Some("line 1"));
    assert!(tail_log("", 0).0.is_empty());

    let running = json!({"status": "running", "started_at": 1_000, "heartbeat_at": 61_000});
    assert_eq!(job_timing(running.as_object().unwrap(), 181_000), "Running for 3 min");
    assert_eq!(job_timing(running.as_object().unwrap(), 301_000), "Running for 5 min, no sign for 4 min");
    let done = json!({"status": "cancelled", "started_at": 1_000, "updated_at": 841_000});
    assert_eq!(job_timing(done.as_object().unwrap(), 2_000_000), "Cancelled after 14 min");
    assert_eq!(log_unavailable_message("forbidden"), "This device may not read process logs.");
    assert_eq!(log_unavailable_message("odd"), "It has no log to show.");

    let mut details = HashMap::new();
    details.insert(
        "j1".into(),
        Ok(json!({"log": {"available": true, "text": "ok\n"}, "progress": {"text": "50%"}})
            .as_object()
            .unwrap()
            .clone()),
    );
    let port = FakeProcessesPort {
        jobs: vec![json!({"job_id": "j1", "title": "Indexer", "kind": "watcher", "status": "running", "session": "s1", "started_at": 1000})],
        details,
        outcomes: HashMap::new(),
    };
    let list = ProcessesPresenter.project((&port, "", 61_000));
    assert_eq!(list.jobs.len(), 1);
    let out = project_process_output(&port, "j1", 0, 61_000);
    assert_eq!(out.title, "Indexer");
    assert_eq!(out.lines, vec!["ok"]);
    assert_eq!(out.owner, "Chat:s1");
    assert!(confirm_stop_message(Some(&ProcessTarget::Job { id: "j1".into(), title: "Indexer".into(), generation: Some(2) })).contains("Indexer"));
    assert_eq!(processes_shortcut_hints(false, true).len(), 2);
}

// ---- Artifacts & Artifact Panel tests ---------------------------------------

#[test]
fn release_metadata_and_plan_outcomes_preserve_only_available_values() {
    use clarp_presenter::artifacts::plan_outcome;
    clarp_core::i18n::set_current("en");
    assert_eq!(plan_outcome(&json!({"goal": "Ship it"})), "Ship it");
    assert_eq!(plan_outcome(&json!({"goal": {"outcome": "Ship it"}})), "Ship it");
    assert!(plan_outcome(&json!({"goal": {"history": []}})).is_empty());
    let mut release = json!({"type": "release", "status": "active", "build": "42"});
    let card = project_artifact_card(&release, |_| false);
    assert!(card.revision.is_empty());
    assert_eq!(card.release_state, "active");
    let detail = project_artifact_detail(&release, "r", Hydration::Ready, None, |_| false).unwrap();
    assert_eq!(detail["summary"], "Build 42");
    release["commit"] = json!("abc123");
    assert_eq!(project_artifact_card(&release, |_| false).revision, "abc123");
    release["version"] = json!("1.2");
    assert_eq!(project_artifact_card(&release, |_| false).revision, "1.2");
}

#[test]
fn plan_summary_counts_match_the_bar_and_detail_without_all_steps() {
    clarp_core::i18n::set_current("en");
    for (items, current) in [
        (json!([]), "In progress"),
        (json!([{"title":"Build", "status":"in_progress"}]), "Build"),
    ] {
        let art = json!({"type":"plan","status":"active","plan":{
            "total_count":3, "completed_count":1, "items":items
        }});
        let card = project_artifact_card(&art, |_| false);
        assert_eq!(card.progress, "1 / 3 completed");
        assert_eq!(card.progress_count, "1/3");
        assert!((card.progress_value - 1.0 / 3.0).abs() < 0.001);
        assert_eq!(card.current, current);
        let detail = project_artifact_detail(&art, "p", Hydration::Ready, None, |_| false).unwrap();
        assert!(detail["summary"].as_str().unwrap().contains("1/3 done"));
    }
    let nested = json!({"type":"plan","plan":{"items":[
        {"status":"completed", "subtasks":[{"status":"blocked","title":"Sign"}]}
    ]}});
    let card = project_artifact_card(&nested, |_| false);
    assert_eq!(card.progress_count, "1/2");
    assert!(card.current_blocked && card.current == "Sign");
    for plan in [
        json!({}), json!({"total_count":3}), json!({"completed_count":1}),
        json!({"total_count":3, "items":[{"status":"completed"}]}),
        json!({"total_count":3, "completed_count":-1}),
        json!({"total_count":3,"completed_count":4}), json!({"total_count":0,"completed_count":0}),
    ] {
        let art = json!({"type":"plan","status":"active","plan":plan});
        let card = project_artifact_card(&art, |_| false);
        assert!(card.progress_count.is_empty() && card.progress_value < 0.);
        let detail = project_artifact_detail(&art, "p", Hydration::Ready, None, |_| false).unwrap();
        assert!(!detail["summary"].as_str().unwrap().contains("done"));
    }
}

#[test]
fn decision_card_shows_each_field_once_and_keeps_distinct_metadata() {
    clarp_core::i18n::set_current("en");
    let mut artifact = json!({
        "type": "decision", "summary": "Wait for the train?",
        "decision": {"status": "pending", "question": "Wait for the train?",
            "context": "Five minutes to change.\nLast sailing.",
            "priority_reason": " Five minutes to change. Last sailing. "}
    });
    let card = project_artifact_card(&artifact, |_| false);
    assert_eq!(card.question, "Wait for the train?");
    assert_eq!(card.context, "Five minutes to change.\nLast sailing.");
    assert!(card.meta.is_empty() && card.summary.is_empty());

    artifact["decision"]["priority_reason"] = json!("Five minutes to change.");
    artifact["decision"]["response_effort"] = json!("short");
    artifact["decision"]["urgency"] = json!("time_sensitive");
    let card = project_artifact_card(&artifact, |_| false);
    assert!(card.meta.contains("About a minute") && card.meta.contains("Time sensitive"));
    assert!(!card.meta.contains("Five minutes"));

    artifact["summary"] = json!("Wait for the train? Weekend service only.");
    artifact["decision"]["priority_reason"] = json!("Five minutes to change. Confirm by noon.");
    let card = project_artifact_card(&artifact, |_| false);
    assert_eq!(card.summary, "Wait for the train? Weekend service only.");
    assert!(card.meta.contains("Five minutes to change. Confirm by noon."));

    artifact["type"] = json!("question");
    artifact["decision"]["status"] = json!("answered");
    artifact["summary"] = json!("Wait for the train?");
    assert!(project_artifact_card(&artifact, |_| false).summary.is_empty());
    artifact["decision"] = Value::Null;
    assert_eq!(project_artifact_card(&artifact, |_| false).summary, "Wait for the train?");
}

#[test]
fn a_decision_context_that_repeats_the_heading_is_left_out() {
    clarp_core::i18n::set_current("en");
    let mut artifact = json!({
        "type": "question", "title": "Ferry times",
        "decision": {"status": "pending", "response_type": "single_choice",
            "question": "Which ferry?", "context": " Which  ferry? "}
    });
    let context = |artifact: &Value| project_artifact_card(artifact, |_| false).context;
    assert!(context(&artifact).is_empty(), "the question is the heading");
    artifact["decision"]["context"] = json!("The last one leaves at nine.");
    assert_eq!(context(&artifact), "The last one leaves at nine.");
    // Without a question the title is the heading.
    artifact["decision"]["question"] = json!(" ");
    artifact["decision"]["context"] = json!("Ferry times");
    let card = project_artifact_card(&artifact, |_| false);
    assert!(card.question.is_empty() && card.context.is_empty());
    assert_eq!(card.title, "Ferry times");
}

#[test]
fn an_answered_question_marks_its_option_and_writes_out_only_other_answers() {
    clarp_core::i18n::set_current("en");
    let settled = |answer: Value| {
        let card = project_artifact_card(&json!({
            "type": "question", "title": "Database",
            "decision": {"status": "answered", "response_type": "single_choice", "allow_custom_text": true,
                "options": [{"id": "pg", "label": "Postgres"}, {"id": "lite", "label": "SQLite"}], "answer": answer}
        }), |_| false);
        assert_eq!(card.options.len(), 2, "the options stay on the card");
        (card.chosen, card.answer, card.resolved)
    };
    let row = |chosen: i32, answer: &str, resolved: &str| (chosen, answer.to_owned(), resolved.to_owned());
    assert_eq!(settled(json!({"option_id": "lite", "label": "SQLite"})), row(1, "", ""));
    assert_eq!(settled(json!({"text": " Postgres "})), row(0, "", ""), "an option's own words mark it");
    assert_eq!(settled(json!({"text": "Neither, use a file"})), row(-1, "Neither, use a file", ""));
    assert_eq!(settled(json!({"option_id": "gone", "label": "MySQL"})), row(-1, "MySQL", ""));
    assert_eq!(settled(Value::Null), row(-1, "", "Answered"));

    // An approval answered in the user's own words is not an approval.
    let words = project_artifact_card(&json!({"type": "decision", "decision": {
        "status": "answered", "response_type": "approval", "answer": {"text": "After lunch"}}}), |_| false);
    assert_eq!((words.answer.as_str(), words.resolved.as_str()), ("After lunch", ""));
    let approved = project_artifact_card(&json!({"type": "decision", "decision": {
        "status": "accepted", "response_type": "approval", "yes_label": "Ship it"}}), |_| false);
    assert_eq!((approved.answer.as_str(), approved.resolved.as_str()), ("", "Approved"));
}

#[test]
fn only_a_request_for_a_typed_value_has_a_field() {
    clarp_core::i18n::set_current("en");
    let pending = |response: &str, options: Value| project_artifact_card(&json!({
        "type": "question", "title": "Sign in",
        "decision": {"status": "pending", "response_type": response, "allow_custom_text": true, "options": options}
    }), |_| false);
    let choice = pending("single_choice", json!([{"id": "a", "label": "A"}, {"id": "b", "label": "B"}]));
    assert!(!choice.allow_custom && choice.options.len() == 2);
    assert!(!pending("approval", json!([])).allow_custom);
    // Nothing else on the card could answer this one.
    let typed = pending("text_input", json!([]));
    assert!(typed.allow_custom && typed.options.is_empty() && !typed.meta.contains("Update Pod"));
    let unknown = pending("ranking", json!([]));
    assert!(!unknown.allow_custom && unknown.meta.contains("Update Pod"));
}

#[test]
fn a_handed_over_browser_can_be_opened_only_while_it_is_open() {
    clarp_core::i18n::set_current("en");
    // As the Host's flat list has it: no payload, and the reason as summary too.
    let row = |status: &str| {
        json!({"artifact_id": "browser-handoff-1", "type": "browser_handoff", "status": status,
               "title": "Sign in", "summary": "The bank asks for BankID.", "reason": "The bank asks for BankID.",
               "handoff_id": "bh_1", "expires_at_ms": (chrono::Utc::now().timestamp() + 100) * 1000})
    };
    let open = project_artifact_card(&row("active"), |_| false);
    assert_eq!((open.label.as_str(), open.title.as_str()), ("Live browser", "Sign in"));
    assert_eq!((open.context.as_str(), open.summary.as_str()), ("The bank asks for BankID.", ""));
    assert_eq!((open.action.as_str(), open.badge.as_str()), ("Open live browser", ""));
    let left = open.handoff_until - clarp_presenter::artifacts::clock_now();
    assert!(open.handoff_active && (98..=100).contains(&left), "{left} s left");
    for (status, badge) in [("completed", "Done"), ("cancelled", "Cancelled"), ("expired", "Expired")] {
        let over = project_artifact_card(&row(status), |_| false);
        assert_eq!((over.badge.as_str(), over.action.as_str(), over.handoff_active), (badge, "", false));
    }
}

#[test]
fn artifacts_countdown_decisions_plans_tables_and_detail_projection() {
    clarp_core::i18n::set_current("en");
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(countdown(100 + 86_400 + 3 * 3600 + 4 * 60 + 5, 100), pair("Remaining", "1d 03:04:05"));
    assert_eq!(countdown(100, 99), pair("Remaining", "00:00:01"));
    assert_eq!(countdown(100, 100), pair("Target reached", "Now"));
    assert_eq!(countdown(100, 159), pair("Target reached", "Now"));
    assert_eq!(countdown(100, 160), pair("Since target", "00:01:00"));

    assert!(relative_ok("src/main.rs"));
    assert!(!relative_ok("../etc/passwd"));
    assert!(!relative_ok("/abs/path"));
    assert_eq!(card_label("code_change"), "Code change");
    assert_eq!(card_label("custom_kind"), "Custom kind");

    for (choice, expected) in [
        ("withdrawn", "Withdrawn by agent"),
        ("superseded", "Closed by your reply"),
        ("", "Discarded"),
    ] {
        let art = json!({"artifact_id": "d", "type": "decision", "decision": {"status": "cancelled", "resolved_choice": choice}});
        assert_eq!(project_artifact_card(&art, |_| false).resolved, expected);
    }

    let plan_art = json!({
        "artifact_id": "p1",
        "type": "plan",
        "title": "Refactor",
        "plan": {
            "title": "Desktop Wave 1",
            "total_count": 3,
            "completed_count": 1,
            "items": [
                {"title": "Step A", "status": "completed"},
                {"title": "Step B", "status": "in_progress", "subtasks": [{"title": "Sub B1", "status": "blocked"}]}
            ],
            "goal": {"outcome": "Fast builds", "history": [{"at": 1700000000000_i64, "kind": "goal_created"}]}
        }
    });
    let card = project_artifact_card(&plan_art, |_| false);
    assert_eq!(card.progress_count, "1/3");
    assert_eq!(card.current, "Step B");
    assert_eq!(
        plan_steps_markdown(&plan_art),
        "- [x] Step A\n- [~] Step B\n  - [!] Sub B1"
    );
    let detail = project_artifact_detail(&plan_art, "p1", Hydration::Ready, None, |_| false).unwrap();
    let body = detail.get("body").and_then(Value::as_str).unwrap();
    assert!(body.contains("Step A") && body.contains("Goal history"));

    let data_art = json!({
        "artifact_id": "t1",
        "type": "data",
        "title": "Bench",
        "columns": ["Crate", "Ms", "c3", "c4", "c5", "c6", "c7", "c8"],
        "rows": [["core", 120, true, false, null, "x", "y", "z"]],
        "chart": {"kind": "bar", "category_column": "Crate", "value_column": "Ms"}
    });
    let data_card = project_artifact_card(&data_art, |_| false);
    assert_eq!(data_card.head.len(), 7);
    assert_eq!(data_card.head[6], "+2");
    assert_eq!(data_card.first_row[6], "…");
    let data_detail = project_artifact_detail(&data_art, "t1", Hydration::Ready, None, |_| false).unwrap();
    assert!(data_detail["body"].as_str().unwrap().contains("======================== 120"));

    let hints = |armed_delete| {
        project_card_hints(
            &CardHintInput {
                id: "a1",
                kind: "audio",
                pending: false,
                approval: false,
                allow_custom: false,
                editing: false,
                chosen: -1,
                option_labels: vec![],
                action: "Play",
                browser: false,
                armed_delete,
            },
            |act| match act {
                "artifact-back" => "Left".into(),
                "artifact-forward" => "Right".into(),
                _ => "K".into(),
            },
        )
    };
    for (armed, label) in [
        (None, "Delete"),
        (Some(LeftThere::Nothing), "Confirm delete"),
        (Some(LeftThere::Goes), "Confirm delete"),
        // Nobody is to think that it is gone for the others.
        (Some(LeftThere::Stays), "Delete only here"),
    ] {
        assert!(hints(armed).iter().any(|h| h.action == "discard" && h.label == label), "{armed:?}");
        assert!(hints(armed).iter().any(|h| h.key == "Left/Right" && h.action == "seek"), "{armed:?}");
    }
}

#[test]
fn artifact_panel_routing_diff_citations_zoom_and_export() {
    let pdf = json!({"artifact_id": "f1", "type": "file", "file_name": "report.PDF"});
    let img = json!({"artifact_id": "f2", "type": "file", "mime_type": "image/png", "file_name": "shot.png"});
    let svg = json!({"artifact_id": "f3", "type": "file", "mime_type": "image/svg+xml", "file_name": "icon.svg"});
    assert!(is_pdf_artifact(&pdf));
    assert!(is_image_file_artifact(&img));
    assert!(!is_image_file_artifact(&svg));
    assert_eq!(panel_route_for_artifact(&pdf, false), PanelRoute::Pdf);
    assert_eq!(panel_route_for_artifact(&img, false), PanelRoute::ImageFile);
    assert_eq!(panel_route_for_artifact(&svg, false), PanelRoute::Media(clarp_presenter::artifact_panel::MediaKind::Image));
    assert_eq!(kind_badge(&pdf), "PDF");
    assert_eq!(format_file_size(2 * (1 << 20)), "2.0 MB");

    let list = vec![pdf.clone(), img.clone()];
    let fp1 = list_fingerprint("s1", "f1", &list);
    let fp2 = list_fingerprint("s1", "f2", &list);
    assert_ne!(fp1, fp2);
    let proj = project_panel_artifacts(&list, "f2");
    assert_eq!(proj.current_index, 1);
    assert!(proj.items[1].active && !proj.items[0].active);

    assert_eq!(normalize_zoom(f32::NAN), 1.0);
    assert_eq!(zoom_label(1.24), "120%");
    assert_eq!(step_zoom_value(3.0, 1), 3.0);
    assert_eq!(step_zoom_value(0.5, -1), 0.5);

    let md = "See [Docs](https://example.com/guide) and file:///src/lib.rs#L10-L20.\n```rust\nhttps://ignored.example.com\n```\nAlso https://example.com/guide.";
    let cits = extract_citations(md);
    assert_eq!(cits.len(), 2);
    assert_eq!(cits[0].kind, "web");
    assert_eq!(cits[1].label, "lib.rs:L10-L20");
    let (path, range) = parse_file_url("file:///tmp/my%20file.rs#L5-L12").unwrap();
    assert_eq!(path.to_str().unwrap(), "/tmp/my file.rs");
    assert_eq!(range, Some((5, 12)));

    let (diff, adds, dels) = compute_unified_diff("a\nb\nc\n", "a\nB\nc\nd\n");
    assert_eq!((adds, dels), (2, 1));
    assert!(diff.iter().any(|l| l.kind == "hunk"));
    assert_eq!(compute_unified_diff("same", "same").0.len(), 0);

    let src = "First para.\n\nSecond target para.\n\nThird para.";
    let ex = excerpt_around_offset(src, 18);
    assert_eq!(ex, "Second target para.");
    let prompt = format_steer_prompt("Spec", &ex, "Tighten wording");
    assert!(prompt.contains("Regarding \"Spec\":") && prompt.contains("> Second target para."));

    let wrapped = format_html_export_doc("A & B", "<tag>");
    assert!(wrapped.starts_with("<!DOCTYPE html>") && wrapped.contains("A &amp; B") && wrapped.contains("&lt;tag&gt;"));
    assert_eq!(format_html_export_doc("Raw", "<html>ok</html>"), "<html>ok</html>");
}

#[test]
fn html_export_wraps_comments_declarations_and_similar_tag_names_as_text() {
    for (raw, escaped) in [
        (
            "<!-- Field notes -->\n# Route\n\nKeep <tag> & spacing.",
            "&lt;!-- Field notes --&gt;\n# Route\n\nKeep &lt;tag&gt; &amp; spacing.",
        ),
        (
            "<!-- Example -->\n\n    <div>literal</div>",
            "&lt;!-- Example --&gt;\n\n    &lt;div&gt;literal&lt;/div&gt;",
        ),
        (
            "<!-- Note -->\n\t<pre>sample</pre>",
            "&lt;!-- Note --&gt;\n\t&lt;pre&gt;sample&lt;/pre&gt;",
        ),
        ("<!-- unfinished", "&lt;!-- unfinished"),
        ("<!NOTE> keep this line", "&lt;!NOTE&gt; keep this line"),
        ("<!DOCTYPE svg>", "&lt;!DOCTYPE svg&gt;"),
        (
            "<!DOCTYPE svg><svg-item>",
            "&lt;!DOCTYPE svg&gt;&lt;svg-item&gt;",
        ),
        (
            "<!-- x --><https://example.test>",
            "&lt;!-- x --&gt;&lt;https://example.test&gt;",
        ),
        (
            "<!-- x --><a@example.test>",
            "&lt;!-- x --&gt;&lt;a@example.test&gt;",
        ),
        ("<!doctype html5>", "&lt;!doctype html5&gt;"),
        ("<!doctype html", "&lt;!doctype html"),
        ("< html>", "&lt; html&gt;"),
        ("< !DOCTYPE html>", "&lt; !DOCTYPE html&gt;"),
        ("<html-example>", "&lt;html-example&gt;"),
        ("<htmlish>", "&lt;htmlish&gt;"),
    ] {
        let doc = format_html_export_doc("A & B", raw);
        assert!(
            doc.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"),
            "{raw}"
        );
        assert!(doc.contains("<title>A &amp; B</title>"));
        assert!(doc.ends_with(&format!("<pre>{escaped}</pre></body></html>\n")));
    }
}

#[test]
fn html_export_preserves_explicit_documents_byte_for_byte() {
    for raw in [
        "<html>ok</html>",
        "<html/>",
        "<!-- Report --><head><title>Report</title></head><body>Report</body>",
        "<!-- Report --><title>Report</title><body><h1>Report</h1></body>",
        "<!-- Page --><article>Field notes</article>",
        "<!-- Report --><body-text>Report</body-text>",
        "<!-- About -->\n<BODY>Report</BODY>",
        r#"<!DOCTYPE svg><svg xmlns="http://www.w3.org/2000/svg"><rect width="20" height="20"/></svg>"#,
        "<!DOCTYPE svg>\n<!-- image -->\n<svg/>",
        "  <HTML lang=\"en\">ok</HTML>\n",
        "<!doctype html>\n<h1>Hi</h1>",
        "<!DOCTYPE html PUBLIC \"example\">\n<html></html>",
        "\u{feff}\n  <!DoCtYpE\tHTML>\n<body>Hi</body>",
        "<!-- Header -->\n<!-- Notes --><html lang=\"en\">ok</html>",
    ] {
        assert_eq!(format_html_export_doc("Rachel", raw), raw);
    }
}

// ---- Dashboards, Intentions, Org tests --------------------------------------

#[test]
fn dashboards_presenter_chunks_metrics_and_indexes_actions() {
    assert_eq!(format_refresh_label(3), "");
    assert_eq!(format_refresh_label(30), "Every 30s");
    assert_eq!(format_refresh_label(120), "Every 2m");
    assert_eq!(format_number(42.0), "42");
    assert_eq!(format_number(3.26), "3.3");
    assert_eq!(format_number(f64::NAN), "0");

    let spec = NativeDashboardSpec {
        header: None,
        sections: vec![NativeDashboardSection {
            title: "Overview".into(),
            subtitle: "Live".into(),
            blocks: vec![
                NativeDashboardBlock::Metrics {
                    columns: 2,
                    items: vec![
                        NativeMetric { label: "A".into(), value: "1".into(), delta: "".into(), tone: DashboardTone::Muted, icon: String::new() },
                        NativeMetric { label: "B".into(), value: "2".into(), delta: "".into(), tone: DashboardTone::Good, icon: String::new() },
                        NativeMetric { label: "C".into(), value: "3".into(), delta: "".into(), tone: DashboardTone::Warn, icon: String::new() },
                    ],
                },
                NativeDashboardBlock::Progress {
                    items: vec![NativeProgress {
                        label: "Done".into(),
                        detail: "".into(),
                        value: 3.0,
                        max: 4.0,
                        tone: DashboardTone::Good,
                    }],
                },
                NativeDashboardBlock::Chart {
                    title: "Latency".into(),
                    subtitle: String::new(),
                    unit: String::new(),
                    style: "bar".into(),
                    items: vec![
                        NativeChartPoint { label: "p50".into(), value: 50.0, tone: DashboardTone::Accent },
                        NativeChartPoint { label: "p99".into(), value: 100.0, tone: DashboardTone::Bad },
                    ],
                },
                NativeDashboardBlock::List {
                    items: vec![NativeListItem {
                        title: "Open".into(),
                        subtitle: "".into(),
                        time: String::new(),
                        value: "".into(),
                        badge: "".into(),
                        tone: DashboardTone::Muted,
                        icon: String::new(),
                        copyable: false,
                        action: Some(NativeDashboardAction {
                            kind: "refresh".into(),
                            ..NativeDashboardAction::default()
                        }),
                    }],
                },
            ],
        }],
        menu: vec![],
    };

    let (blocks, actions) = project_native_blocks(&spec);
    assert_eq!(blocks[0].kind, "section-header");
    assert_eq!(blocks[0].title, "Overview");
    // 3 metrics in 2 columns -> 2 metric row blocks.
    assert_eq!(blocks[1].metrics.len(), 2);
    assert_eq!(blocks[2].metrics.len(), 1);
    assert_eq!(blocks[3].progress[0].percent_label, "75%");
    assert!((blocks[4].bars[0].ratio - 0.5).abs() < 1e-5);
    assert_eq!(blocks[5].rows[0].action_index, 0);
    assert_eq!(actions.len(), 1);
}

struct FakeIntentionsPort {
    items: Vec<IntentionItem>,
    summary: IntentionsSummary,
    selected: String,
}

impl IntentionsDataPort for FakeIntentionsPort {
    fn chat_name(&self, session: &str) -> String {
        format!("Agent({session})")
    }
    fn filtered_intentions(&self) -> Vec<&IntentionItem> {
        self.items.iter().collect()
    }
    fn filtered_uncaptured_intentions(&self) -> Vec<&IntentionItem> {
        Vec::new()
    }
    fn uncaptured_count(&self) -> usize {
        0
    }
    fn intentions_summary(&self) -> &IntentionsSummary {
        &self.summary
    }
    fn selected_intention_id(&self) -> &str {
        &self.selected
    }
    fn selected_intention(&self) -> Option<&IntentionItem> {
        self.items.iter().find(|i| i.id == self.selected)
    }
    fn intentions_filter(&self) -> IntentionFilter {
        IntentionFilter::Active
    }
    fn intentions_query(&self) -> &str {
        ""
    }
    fn intentions_loading(&self) -> bool {
        false
    }
    fn intentions_mutating(&self) -> bool {
        false
    }
    fn intentions_error(&self) -> &str {
        ""
    }
    fn intentions_notice(&self) -> &str {
        ""
    }
    fn intentions_evidence_gate(&self) -> Option<(&str, &str)> {
        None
    }
}

#[test]
fn intention_card_and_drawer_keep_their_own_message_in_a_shared_chat() {
    let question = |id: &str, reply: &str| IntentionItem {
        id: id.into(),
        question: true,
        owner_session: "ada".into(),
        answer_message_id: reply.into(),
        ..Default::default()
    };
    let port = FakeIntentionsPort {
        items: vec![question("one", "a1"), question("two", "a2")],
        summary: IntentionsSummary::default(),
        selected: "two".into(),
    };
    let vm = IntentionsPresenter.project((&port, Utc::now()));
    assert_eq!(vm.items[0].chat.message_id, "a1");
    assert_eq!(vm.items[1].chat.message_id, "a2");
    assert_eq!(vm.items[1].chat.session, "ada");
    assert_eq!(vm.selected.unwrap().chat, vm.items[1].chat);
}

#[test]
fn intentions_and_org_presenters_format_stamps_progress_and_governance() {
    let now = Utc.with_ymd_and_hms(2026, 12, 10, 12, 0, 0).unwrap();
    assert_eq!(
        format_relative_stamp(now.timestamp_millis() - 20_000, now),
        "Just now"
    );
    assert_eq!(
        format_relative_stamp(now.timestamp_millis() - 5 * 60_000, now),
        "5 minutes ago"
    );
    assert_eq!(
        format_relative_stamp(now.timestamp_millis() - 3 * 3_600_000, now),
        "3 hours ago"
    );
    assert_eq!(
        format_relative_stamp(now.timestamp_millis() - 2 * 86_400_000, now),
        "2 days ago"
    );

    let item = IntentionItem {
        id: "int-1".into(),
        title: "Modularize Desktop".into(),
        status: IntentionStatus::Active,
        owner_session: "s-owner".into(),
        completed_steps: 2,
        total_steps: 4,
        updated_at: now.timestamp_millis() - 120_000,
        evidence: vec![IntentionEvidence {
            kind: "url".into(),
            label: "PR".into(),
            target: "https://example.com/pr/1".into(),
        }],
        ..IntentionItem::default()
    };
    let (p, lbl) = progress_parts(&item);
    assert!((p - 0.5).abs() < 1e-5);
    assert_eq!(lbl, "2 of 4 steps");

    let port = FakeIntentionsPort {
        items: vec![item],
        summary: IntentionsSummary { total: 1, active: 1, ..Default::default() },
        selected: "int-1".into(),
    };
    let vm = IntentionsPresenter.project((&port, now));
    assert_eq!(vm.items[0].owner_label, "Agent(s-owner)");
    assert_eq!(vm.items[0].detail, "Agent(s-owner), 2 of 4 steps");
    assert_eq!(
        vm.items[0].state, "",
        "an open item is not labelled active in the open list"
    );
    assert_eq!(
        vm.selected.as_ref().unwrap().line,
        "Agent(s-owner), 2 of 4 steps, active"
    );
    assert!(!vm.items[0].actionable);
    let mut question = IntentionItem {
        question: true,
        source_kind: "quick_chat_unrouted".into(),
        status: IntentionStatus::Blocked,
        ..Default::default()
    };
    let row = clarp_presenter::intentions::project_intention_row(&port, &question, "", now);
    assert!(row.unrouted && row.actionable && row.question);
    for (status, state) in [
        (IntentionStatus::Blocked, "Blocked"),
        (IntentionStatus::WaitingOnYou, "Waiting for you"),
        (IntentionStatus::PossiblyDropped, "Maybe dropped"),
    ] {
        question.status = status;
        let row = clarp_presenter::intentions::project_intention_row(&port, &question, "", now);
        assert_eq!((row.state.as_str(), row.actionable), (state, true));
    }
    question.owner_session = "ada".into();
    question.status = IntentionStatus::Active;
    let row = clarp_presenter::intentions::project_intention_row(&port, &question, "", now);
    assert!(!row.unrouted && row.actionable);
    question.answer = "Platform 4".into();
    question.status = IntentionStatus::Verify;
    let row = clarp_presenter::intentions::project_intention_row(&port, &question, "", now);
    assert!(row.answered && row.state.is_empty());
    assert_eq!(row.detail, "Agent(ada) has answered. Is it enough?");
    question.status = IntentionStatus::Closed;
    assert!(!clarp_presenter::intentions::project_intention_row(&port, &question, "", now).actionable);
    assert!(vm.items[0].selected);
    assert!(vm.selected.as_ref().unwrap().evidence[0].clickable);

    assert_eq!(split_csv(" a, , b , c "), vec!["a", "b", "c"]);
    let roles = parse_role_map("admins=owner, eng=member");
    assert_eq!(roles, BTreeMap::from([("admins".into(), "owner".into()), ("eng".into(), "member".into())]));
    assert_eq!(format_role_map(&roles), "admins=owner, eng=member");
    assert_eq!(short_hash("0123456789abcdef"), "0123456789ab");

    let bundle = OrgSignedBundle {
        revision: 7,
        effective_classification: "confidential".into(),
        require_local_stt: true,
        denied_tools: vec!["shell".into()],
        ..OrgSignedBundle::default()
    };
    let bvm = project_bundle(&bundle);
    assert_eq!(bvm.revision, "7");
    assert!(bvm.local_stt);
    assert_eq!(bvm.tools, "shell");

    let audit = project_audit_rows(
        &[
            OrgAuditEntry {
                seq: 1,
                actor_user_id: String::new(),
                action: "boot".into(),
                entry_hash: "abcdef0123456789".into(),
                ..Default::default()
            },
            OrgAuditEntry {
                seq: 2,
                actor_user_id: "u1".into(),
                action: "login".into(),
                entry_hash: "short".into(),
                ..Default::default()
            },
        ],
        &Default::default(),
        "",
        "",
        clarp_core::i18n::format::Clock::H24,
    );
    assert_eq!(audit[0].seq, 2);
    assert_eq!(audit[1].member, "System");
    assert_eq!(audit[1].hash_short, "abcdef012345");
}
