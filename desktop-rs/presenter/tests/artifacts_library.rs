use std::collections::{HashMap, HashSet};

use chrono::{TimeZone, Utc};
use clarp_core::json::Object;
use clarp_presenter::artifacts_library::{
    ArtifactFilter, ArtifactsLibraryPresenter, artifact_timestamp_ms, classify_artifact,
    project_artifacts_library,
};
use clarp_presenter::ports::{ArtifactsLibraryDataPort, Presenter};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeArtifactsPort {
    artifacts: Vec<Value>,
    names: HashMap<String, String>,
    pending: HashSet<(String, String)>,
    loading: bool,
    error: String,
}

impl ArtifactsLibraryDataPort for FakeArtifactsPort {
    fn update_artifacts(&self) -> &[Value] {
        &self.artifacts
    }

    fn chat_name(&self, session: &str) -> String {
        self.names
            .get(session)
            .cloned()
            .unwrap_or_else(|| session.to_owned())
    }

    fn update_action_pending(&self, kind: &str, id: &str) -> bool {
        self.pending.contains(&(kind.to_owned(), id.to_owned()))
    }

    fn artifact_is_viewable_report(&self, artifact: &Object) -> bool {
        clarp_core::text::artifact_is_viewable_report(artifact)
    }

    fn updates_loading(&self) -> bool {
        self.loading
    }

    fn updates_error(&self) -> &str {
        &self.error
    }
}

fn obj(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

#[test]
fn classifies_all_artifact_kinds_into_filter_buckets() {
    assert_eq!(
        classify_artifact(&obj(json!({"type": "report", "title": "Weekly"}))),
        ArtifactFilter::Reports
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "document", "title": "Spec"}))),
        ArtifactFilter::Reports
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "research", "title": "Audit"}))),
        ArtifactFilter::Reports
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "code_change", "title": "Patch"}))),
        ArtifactFilter::Reports
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "html_form", "read_only": true, "title": "HTML Report"}))),
        ArtifactFilter::Reports
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "html_form", "mode": "report", "title": "Brief"}))),
        ArtifactFilter::Reports
    );

    assert_eq!(
        classify_artifact(&obj(json!({"type": "plan", "title": "Rollout"}))),
        ArtifactFilter::Plans
    );
    assert_eq!(
        classify_artifact(&obj(json!({
            "type": "html_form",
            "title": "Feedback form",
            "answer_schema": {"properties": {"rating": {"type": "number"}}}
        }))),
        ArtifactFilter::Plans
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "render_spec", "title": "Intake"}))),
        ArtifactFilter::Plans
    );

    assert_eq!(
        classify_artifact(&obj(json!({"type": "video", "title": "Demo"}))),
        ArtifactFilter::Media
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "audio", "title": "Voice note"}))),
        ArtifactFilter::Media
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "story", "title": "Shipped"}))),
        ArtifactFilter::Media
    );
    assert_eq!(
        classify_artifact(&obj(json!({
            "type": "file",
            "file_name": "diagram.png",
            "mime_type": "image/png"
        }))),
        ArtifactFilter::Media
    );

    assert_eq!(
        classify_artifact(&obj(json!({
            "type": "file",
            "file_name": "invoice.pdf",
            "mime_type": "application/pdf"
        }))),
        ArtifactFilter::Files
    );
    assert_eq!(
        classify_artifact(&obj(json!({"type": "directory", "relative_path": "docs"}))),
        ArtifactFilter::Files
    );
}

#[test]
fn sorts_newest_first_and_preserves_feed_order_on_ties() {
    let now = Utc.timestamp_millis_opt(1_700_000_120_000).unwrap();
    let mut port = FakeArtifactsPort::default();
    port.names.insert("rachel".into(), "Rachel".into());
    port.names.insert("mike".into(), "Mike".into());
    port.artifacts = vec![
        json!({
            "artifact_id": "old",
            "type": "document",
            "title": "Older doc",
            "session": "rachel",
            "updated_at": 1_700_000_000_000i64
        }),
        json!({
            "artifact_id": "tie-a",
            "type": "plan",
            "title": "Tie A",
            "session": "mike",
            "updated_at": 1_700_000_060_000i64
        }),
        json!({
            "artifact_id": "tie-b",
            "type": "report",
            "title": "Tie B",
            "session": "rachel",
            "updated_at": 1_700_000_060i64
        }),
        json!({
            "artifact_id": "newest",
            "type": "video",
            "title": "Latest demo",
            "session": "mike",
            "updated_at": 1_700_000_100_000i64
        }),
        // CI runs stay in their chat, excluded just like Updates.
        json!({
            "artifact_id": "ci-1",
            "type": "workflow_run",
            "title": "Build",
            "session": "mike",
            "updated_at": 1_700_000_119_000i64
        }),
    ];

    let vm = project_artifacts_library(&port, ArtifactFilter::All, "", None, now);
    let ids: Vec<&str> = vm.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["newest", "tie-a", "tie-b", "old"]);
    assert_eq!(vm.total_count, 4);
    assert_eq!(vm.count_all, 4);
    assert_eq!(vm.count_reports, 2);
    assert_eq!(vm.count_plans, 1);
    assert_eq!(vm.count_media, 1);
    assert_eq!(vm.items[0].agent_name, "Mike");
    assert_eq!(vm.items[0].updated_label, "Just now");
    assert_eq!(vm.items[1].updated_label, "1 minute ago");
    assert_eq!(vm.items[3].updated_label, "2 minutes ago");
}

#[test]
fn filters_by_search_query_across_title_summary_and_agent_name() {
    let now = Utc.timestamp_millis_opt(1_700_000_200_000).unwrap();
    let mut port = FakeArtifactsPort::default();
    port.names.insert("rachel".into(), "Rachel Ops".into());
    port.names.insert("theo".into(), "Theo Design".into());
    port.artifacts = vec![
        json!({
            "artifact_id": "r1",
            "type": "report",
            "title": "Q4 Budget Analysis",
            "summary": "Cloud spend breakdown",
            "session": "rachel",
            "updated_at": 1_700_000_150_000i64
        }),
        json!({
            "artifact_id": "f1",
            "type": "file",
            "file_name": "architecture.pdf",
            "mime_type": "application/pdf",
            "summary": "System topology",
            "session": "theo",
            "updated_at": 1_700_000_140_000i64
        }),
        json!({
            "artifact_id": "d1",
            "type": "decision",
            "title": "Switch billing tier",
            "question": "Approve cloud spend cap?",
            "session": "rachel",
            "updated_at": 1_700_000_130_000i64
        }),
        json!({
            "artifact_id": "q1",
            "type": "question",
            "title": "Cloud region",
            "question": "Which cloud region?",
            "decision": {"status": "answered"},
            "session": "rachel",
            "updated_at": 1_700_000_120_000i64
        }),
    ];

    // Search by agent name.
    let by_agent = project_artifacts_library(&port, ArtifactFilter::All, "theo", None, now);
    assert_eq!(by_agent.items.len(), 1);
    assert_eq!(by_agent.items[0].id, "f1");
    assert_eq!(by_agent.items[0].kind, "PDF");

    // Multi-token search spanning agent name + summary.
    let multi = project_artifacts_library(&port, ArtifactFilter::All, "rachel cloud", None, now);
    let ids: Vec<&str> = multi.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["r1"], "questions and decisions, open or answered, stay in Updates");
    assert_eq!(multi.count_reports, 1);
    assert_eq!(multi.count_all, 1);
    assert_eq!(multi.total_count, 2);

    // Combine search with filter chip.
    let reports_only = project_artifacts_library(&port, ArtifactFilter::Reports, "rachel cloud", None, now);
    assert_eq!(reports_only.items.len(), 1);
    assert_eq!(reports_only.items[0].id, "r1");
}

#[test]
fn armed_delete_and_pending_discard_flags_propagate() {
    let now = Utc.timestamp_millis_opt(1_700_000_200_000).unwrap();
    let mut port = FakeArtifactsPort {
        artifacts: vec![
            json!({
                "artifact_id": "a1",
                "type": "document",
                "title": "Notes",
                "session": "rachel",
                "updated_at": 1_700_000_100_000i64
            }),
            json!({
                "artifact_id": "a2",
                "type": "document",
                "title": "Draft",
                "session": "rachel",
                "updated_at": 1_700_000_090_000i64
            }),
        ],
        ..Default::default()
    };
    port.pending
        .insert(("artifact-discard".into(), "a2".into()));

    let vm = ArtifactsLibraryPresenter.project((&port, ArtifactFilter::All, "", Some("a1"), now));
    assert!(vm.items[0].can_delete);
    assert!(vm.items[0].confirm_delete);
    assert!(!vm.items[0].deleting);
    assert!(!vm.items[1].confirm_delete);
    assert!(vm.items[1].deleting);
}

#[test]
fn parses_rfc3339_seconds_and_millis_timestamps() {
    assert_eq!(
        artifact_timestamp_ms(&obj(json!({"updated_at": 1_700_000_000i64}))),
        1_700_000_000_000
    );
    assert_eq!(
        artifact_timestamp_ms(&obj(json!({"updated_at": 1_700_000_000_500i64}))),
        1_700_000_000_500
    );
    assert_eq!(
        artifact_timestamp_ms(&obj(json!({"created_at": "2026-12-11T05:00:00Z"}))),
        Utc.with_ymd_and_hms(2026, 12, 11, 5, 0, 0)
            .unwrap()
            .timestamp_millis()
    );
}

#[test]
fn library_filter_combines_host_category_and_library_name_search() {
    use clarp_presenter::artifacts_library::project_library_selection;

    let port = FakeArtifactsPort {
        artifacts: vec![
            json!({"artifact_id":"guide", "type":"document", "title":"Guide",
                "session":"@home/ada", "library_id":"lib-study", "library_name":"Study notes"}),
            json!({"artifact_id":"scan", "type":"file", "title":"Scan",
                "session":"@home/ada", "library_id":"lib-study", "library_name":"Study notes"}),
            json!({"artifact_id":"remote", "type":"document", "title":"Guide",
                "session":"@work/ada", "library_id":"lib-study", "library_name":"Study notes"}),
            json!({"artifact_id":"default", "type":"document", "title":"Guide",
                "session":"@home/ada", "agent_id":"ada-id", "agent_name":"Ada"}),
        ],
        ..Default::default()
    };
    let vm = project_library_selection(
        &port, ArtifactFilter::Reports, "study notes", None, Utc::now(), Some(("home", "lib-study")),
    );
    assert_eq!(vm.items.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["guide"]);
    assert_eq!(vm.count_all, 2);
    assert_eq!(vm.count_files, 1);
    let fallback = project_library_selection(
        &port, ArtifactFilter::Reports, "ada", None, Utc::now(), Some(("home", "agent:ada-id")),
    );
    assert_eq!(fallback.items[0].library_name, "Ada");
}

#[test]
fn stories_are_in_no_list_count_or_library_and_plans_still_are() {
    use clarp_presenter::artifacts_library::library_choices;
    let port = FakeArtifactsPort {
        artifacts: vec![
            json!({"artifact_id":"doc","type":"document","session":"ada","agent_id":"a","agent_name":"Ada"}),
            json!({"artifact_id":"goal","type":"plan","session":"ada","agent_id":"a","agent_name":"Ada"}),
            json!({"artifact_id":"glimpse","type":"story","session":"ada","agent_id":"a","agent_name":"Ada"}),
            json!({"artifact_id":"only","type":"story","session":"bo","agent_id":"b","agent_name":"Bo"}),
        ],
        ..Default::default()
    };
    let vm = project_artifacts_library(&port, ArtifactFilter::All, "", None, Utc::now());
    let mut ids: Vec<&str> = vm.items.iter().map(|i| i.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["doc", "goal"]);
    assert_eq!((vm.total_count, vm.count_all, vm.count_media, vm.count_plans), (2, 2, 0, 1));
    let choices = library_choices(&port, []);
    assert_eq!(choices.len(), 1, "an agent with nothing but Stories has no library");
    assert_eq!(choices[0].row.artifact_count, 2);
}

#[test]
fn choices_keep_empty_custom_libraries_and_synthesize_legacy_agent_counts() {
    use clarp_core::artifact_libraries::{Kind, Library};
    use clarp_presenter::artifacts_library::library_choices;
    let port = FakeArtifactsPort {
        artifacts: vec![
            json!({"artifact_id":"one","type":"document","session":"ada","agent_id":"a","agent_name":"Ada"}),
            json!({"artifact_id":"two","type":"document","session":"ada","agent_id":"a","agent_name":"Ada"}),
            json!({"artifact_id":"archived","type":"document","session":"ada","agent_id":"a","archived_at":1}),
        ],
        ..Default::default()
    };
    let custom = Library { library_id: "lib-study".into(), kind: Kind::Custom, name: "Study".into(), artifact_count: 0 };
    let choices = library_choices(&port, [("server", &custom)]);
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].row, custom);
    assert_eq!(choices[1].row.kind, Kind::Agent);
    assert_eq!(choices[1].row.library_id, "agent:a");
    assert_eq!(choices[1].row.artifact_count, 2);
}

#[test]
fn audio_cards_show_chapter_count_and_match_author_search() {
    let port = FakeArtifactsPort {
        artifacts: vec![json!({
            "type": "audio", "artifact_id": "book", "title": "Voice lessons",
            "chapters": [{"title":"Intro"}, {"title":"Lesson"}], "author": "Síle Author"
        }), json!({
            "type": "audio", "artifact_id": "clip", "title": "Plain clip",
            "payload": {"chapters": [{"title":"Legacy extension","url":"/media/foreign"}]}
        })],
        ..Default::default()
    };
    let now = Utc::now();
    let book = project_artifacts_library(&port, ArtifactFilter::Media, "SÍLE lessons", None, now);
    assert_eq!(book.items.len(), 1);
    assert_eq!(book.items[0].id, "book");
    assert_eq!(book.items[0].progress, "2 chapters");
    let plain = project_artifacts_library(&port, ArtifactFilter::Media, "plain", None, now);
    assert_eq!(plain.items.len(), 1);
    assert!(plain.items[0].progress.is_empty());
}
