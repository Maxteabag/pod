use super::browser::network_grant;
use super::*;

#[test]
fn w_opens_the_work_at_the_keyboard_else_the_next_turns_else_the_latest() {
    // Rows: a prompt, a reply with work, a card, a reply with work, the Running box.
    let works = ["", "live:work:t-1", "", "live:work:t-2", "live:fold:t-3"];
    assert_eq!(work_target(&works, None), Some(4), "no place: the latest turn, the running one");
    assert_eq!(work_target(&works, Some(1)), Some(1), "on a reply: its own work");
    assert_eq!(work_target(&works, Some(0)), Some(1), "on a prompt: its turn's reply");
    assert_eq!(work_target(&works, Some(2)), Some(3), "on a card in a turn: that turn's reply");
    let finished = ["", "live:work:t-1", "", ""];
    assert_eq!(work_target(&finished, Some(3)), Some(1), "after the last reply: the latest");
    assert_eq!(work_target(&finished, Some(9)), Some(1), "a place gone from the chat: the latest");
    assert_eq!(work_target(&["", ""], None), None, "nothing to open");
    assert_eq!(work_target(&[], Some(0)), None);
}

#[test]
fn a_cancelled_decision_says_why() {
    let cancelled = |choice: &str| {
        let artifact = serde_json::json!({"artifact_id": "d", "type": "decision", "decision": {"status": "cancelled", "resolved_choice": choice}});
        artifact_item(&artifact).resolved.to_string()
    };
    assert_eq!(cancelled("withdrawn"), "Withdrawn by agent");
    assert_eq!(cancelled("superseded"), "Closed by your reply");
    assert_eq!(cancelled(""), "Discarded");
}

/// The Host's default representation: the flat fields again under
/// `payload` (server/lib/artifacts.py `_public`).
fn with_payload(flat: &Value) -> Value {
    const PUBLIC: &[&str] = &["content", "url", "version", "read_only", "connect_origins", "answer_schema", "columns", "rows",
        "duration_ms", "mime_type", "file_name", "commit", "branch", "repository", "diff", "files_changed", "target_at",
        "conclusion", "current_step", "total_steps", "completed_steps", "run_url", "workflow_name", "sources", "relative_path", "root"];
    let mut full = flat.clone();
    let payload: serde_json::Map<String, Value> =
        flat.as_object().unwrap().iter().filter(|(k, _)| PUBLIC.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    full["payload"] = Value::Object(payload);
    full
}

/// A card's fields and its lists' rows (models compare by pointer).
fn card(artifact: &Value) -> String {
    use slint::Model;
    let item = artifact_item(artifact);
    let rows = |model: Vec<String>| model.join("|");
    format!(
        "{item:?} first_row={} head={} hints={} options={}",
        rows(item.first_row.iter().map(|r| format!("{r:?}")).collect()),
        rows(item.head.iter().map(|r| format!("{r:?}")).collect()),
        rows(item.hints.iter().map(|r| format!("{r:?}")).collect()),
        rows(item.options.iter().map(|r| format!("{r:?}")).collect()),
    )
}

#[test]
fn every_card_reads_the_same_from_flat_v1_as_from_the_full_representation() {
    use serde_json::json;
    let flat = [
        json!({"artifact_id": "r", "type": "html_form", "title": "Report", "status": "ready", "content": "<p>Hi</p>", "version": 2,
               "read_only": true, "connect_origins": ["https://api.example"], "updated_at": 5}),
        json!({"artifact_id": "f", "type": "html_form", "title": "Form", "status": "ready", "content": "<form></form>", "version": 1,
               "answer_schema": {"type": "object", "properties": {"a": {"type": "string"}}}}),
        json!({"artifact_id": "d", "type": "decision", "title": "Ship?", "status": "ready",
               "decision": {"decision_id": "d1", "status": "pending", "revision": 1}}),
        json!({"artifact_id": "q", "type": "question", "title": "Which?", "status": "ready",
               "decision": {"decision_id": "q1", "status": "pending", "revision": 1, "response_type": "text_input"}}),
        json!({"artifact_id": "p", "type": "plan", "title": "Plan", "status": "active", "plan": {"total_count": 3, "completed_count": 1}}),
        json!({"artifact_id": "doc", "type": "document", "title": "Notes", "summary": "S", "content": "# Notes"}),
        json!({"artifact_id": "data", "type": "data", "title": "Rows", "columns": ["a"], "rows": [[1]]}),
        json!({"artifact_id": "au", "type": "audio", "title": "Clip", "url": "/media/a.m4a", "duration_ms": 1000}),
        json!({"artifact_id": "cc", "type": "code_change", "title": "Diff", "commit": "abc", "branch": "b", "files_changed": 2}),
        json!({"artifact_id": "wf", "type": "workflow_run", "title": "CI", "conclusion": "failure", "total_steps": 4, "completed_steps": 2}),
        json!({"artifact_id": "cd", "type": "countdown", "title": "Launch", "target_at": 1_900_000_000_000_i64}),
    ];
    for flat in &flat {
        let full = with_payload(flat);
        assert_eq!(card(flat), card(&full), "{}", flat["artifact_id"]);
        assert_eq!(is_report(flat), is_report(&full), "{}", flat["artifact_id"]);
        assert_eq!(network_grant(flat), network_grant(&full), "{}", flat["artifact_id"]);
        let id = flat["artifact_id"].as_str().unwrap();
        assert_eq!(
            clarp_core::text::report_for_artifact(std::slice::from_ref(flat), id, "http://host"),
            clarp_core::text::report_for_artifact(std::slice::from_ref(&full), id, "http://host"),
            "{id}"
        );
    }
    assert!(is_report(&flat[0]) && !is_report(&flat[1]));
    assert_eq!(network_grant(&flat[0]), serde_json::json!(["https://api.example"]));
}

/// The Host's rule (server/lib/html_forms.py): an html_form is a report
/// exactly when `read_only` is true; the flag is flattened, so every
/// representation carries it. The canonical snapshot's forms (empty
/// `answer_schema` in the payload, no `read_only`) are forms on the Host,
/// and the desktop reads them so in every shape.
#[test]
fn html_forms_are_reports_exactly_when_the_host_says_read_only() {
    let fixture = |name: &str| -> Value {
        let path = format!("{}/../tests/fixtures/summary-v1/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
    };
    let mut seen = 0;
    for list in ["01-artifacts-flat-v1.body", "01-artifacts-default.body", "01-artifacts-summary-v1.body"] {
        for row in fixture(list)["artifacts"].as_array().unwrap().iter().filter(|r| r["type"] == "html_form") {
            let host = row.get("read_only").or_else(|| row["payload"].get("read_only")) == Some(&Value::Bool(true));
            assert_eq!(is_report(row), host, "{list}: {}", row["title"]);
            assert_eq!(artifact_item(row).label, if host { "Report" } else { "Form" }, "{list}: {}", row["title"]);
            seen += 1;
        }
    }
    for shape in ["default", "flat-v1", "bogus"] {
        assert!(!is_report(&fixture(&format!("04-item-html_form_report-{shape}.body"))["artifact"]), "{shape}");
    }
    assert_eq!(seen, 18, "six forms in each of three lists");
    // A read-only report keeps its flag at the top level in flat-v1.
    assert!(is_report(&serde_json::json!({"type": "html_form", "read_only": true})));
}

#[test]
fn only_unfinished_states_get_a_badge() {
    assert_eq!(badge("cancelled"), "Cancelled");
    assert_eq!(badge("active"), "");
}

#[test]
fn svg_detection_never_slices_a_utf8_scalar() {
    assert!(super::browser::starts_with_svg("<SVG width='10'>"));
    for text in ["ℹ🛶", "abcø", "a🛶", "<sv🎨", "🛶"] {
        assert!(!super::browser::starts_with_svg(text));
    }
}

/// A chat opened again keeps its cards' models; one that changed while the
/// chat was away says so, because its row then has another height.
#[test]
fn cards_brought_up_to_date_say_whether_any_changed() {
    let options = |names: &[&str]| {
        let options: Vec<crate::ArtifactOption> = names
            .iter()
            .map(|n| crate::ArtifactOption {
                label: (*n).into(),
                ..Default::default()
            })
            .collect();
        slint::ModelRc::new(slint::VecModel::from(options))
    };
    let item = |id: &str, title: &str| crate::ArtifactItem {
        id: id.into(),
        title: title.into(),
        options: options(&["Yes", "No"]),
        ..Default::default()
    };
    let model = slint::VecModel::default();
    assert!(update_cards(&model, vec![item("a", "One")]), "a new card");
    assert!(
        !update_cards(&model, vec![item("a", "One")]),
        "the same card in new lists"
    );
    assert!(
        update_cards(&model, vec![item("a", "Two")]),
        "another title"
    );
    let mut fewer = item("a", "Two");
    fewer.options = options(&["Yes"]);
    assert!(update_cards(&model, vec![fewer]), "one option fewer");
    assert!(update_cards(&model, Vec::new()), "no card any more");
    assert!(!update_cards(&model, Vec::new()));
}
