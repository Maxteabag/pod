//! Panel history and dispatch only. No network, native windows or OS openers.
use clarp_engine::{Config, Engine};
use serde_json::{Value, json};
use slint::SharedString;

use super::canvas::{CanvasKey, HISTORY_BYTES, HISTORY_COUNT, History};
use super::external::{ExternalOpenAction, ExternalOpenInput, resolve_external_open_action};
use super::viewer::{HostReport, Owner, ReportOpen};

fn document(text: &str) -> Value {
    json!({
        "type":"document", "artifact_id":"shared", "session":"reviewer",
        "version":1, "title":"Notes", "updated_at":1700000000000_i64,
        "content":text
    })
}

fn owner(server: &str) -> Owner<'_> {
    Owner {
        server,
        origin: format!("{server}|https://same.invalid"),
        pairing: None,
        peer: false,
    }
}

fn capture(owner: &Owner<'_>, row: &Value, history: &mut History) -> HostReport {
    let source = SharedString::from(row["content"].as_str().unwrap());
    let page = row["type"] == "html_form";
    let mut report = HostReport::from_row(owner, "shared", row, &source, page, true).unwrap();
    report.live_number = history.record(&report.key, Some(report.marker.clone()), source, page);
    report
}

#[test]
fn same_id_and_address_do_not_transfer_a_hosts_history_or_local_edits() {
    let a = owner("alpha");
    let b = owner("beta");
    let mut history = History::default();
    let first = capture(&a, &document("[A](https://a.invalid)"), &mut history);
    history.record(&first.key, None, "private edit".into(), false);
    let second = capture(&b, &document("[B](https://b.invalid)"), &mut history);
    let rows = history.versions(&second.key);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text.as_str(), "[B](https://b.invalid)");
    assert_eq!(
        history.versions(&first.key)[1].text.as_str(),
        "private edit"
    );
    assert!(!first.matches(&second.key, &document("[A](https://a.invalid)")));

    let moved = Owner {
        origin: "alpha|https://other.invalid".into(),
        ..owner("alpha")
    };
    assert!(moved.key("shared", &document("A")).unwrap() != first.key);
    let mut other_session = document("A");
    other_session["session"] = json!("someone-else");
    assert!(a.key("shared", &other_session).unwrap() != first.key);
    let peer = Owner {
        peer: true,
        ..owner("beta")
    };
    let mut row = document("peer");
    assert!(peer.key("shared", &row).is_none());
    row["session"] = json!("@alpha/reviewer");
    assert!(peer.key("shared", &row).is_none());
    row["session"] = json!("@beta/reviewer");
    assert!(peer.key("shared", &row).is_some());
    assert!(a.key("shared", &row).is_none());
    assert!(peer.key("other", &row).is_none());
    assert!(owner("").key("shared", &document("unbound")).is_none());
}

#[test]
fn replacing_a_pairing_at_the_same_address_is_a_new_history() {
    // Two actual, offline engines, including the opaque identity that
    // changes on peer replacement even with equal server ID and URL.
    let engine = || {
        Engine::new(
            Config {
                base_url: "https://same.invalid".into(),
                token: "fixture".into(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    };
    let first = engine();
    let replacement = engine();
    let authority = |engine: &Engine| Owner {
        pairing: Some(engine.media_pairing_for("").unwrap()),
        ..owner("alpha")
    };
    let row = document("same bytes");
    let mut history = History::default();
    let original = capture(&authority(&first), &row, &mut history);
    let again = capture(&authority(&first), &row, &mut history);
    let replaced = capture(&authority(&replacement), &row, &mut history);
    assert!(original.key == again.key);
    assert!(original.key != replaced.key);
    assert!(!original.matches(&replaced.key, &row));
}

#[test]
fn version_and_bytes_both_matter_and_edits_are_never_the_live_revision() {
    let owner = owner("alpha");
    let mut history = History::default();
    let mut row = document("[old](https://old.invalid)");
    let first = capture(&owner, &row, &mut history);
    row["title"] = json!("Better notes");
    row["updated_at"] = json!(0);
    assert_eq!(capture(&owner, &row, &mut history).live_number, Some(1));
    row["version"] = json!("1");
    assert!(!first.matches(&first.key, &row));
    let typed = capture(&owner, &row, &mut history);
    assert_eq!(typed.live_number, Some(2));
    row["content"] = json!("[new](https://new.invalid)");
    assert!(!typed.matches(&typed.key, &row));
    let mut mounted = capture(&owner, &row, &mut history);
    let versions = history.versions(&mounted.key);
    assert_eq!(versions.len(), 3);
    assert!(mounted.follows(&versions[2].text));
    assert!(!mounted.follows(&versions[0].text));
    assert!(!mounted.select(Some(1), false, true));
    assert!(!mounted.follows(&versions[2].text));
    assert_eq!(mounted.action(true, false), ReportOpen::LocalCopy);
    assert!(mounted.select(Some(3), false, true));
    assert_eq!(mounted.action(true, false), ReportOpen::Host);
    let edit = history.record(&mounted.key, None, versions[2].text.clone(), false);
    assert_eq!(edit, Some(4));
    assert!(!mounted.select(edit, false, true));
    assert_eq!(mounted.action(true, false), ReportOpen::LocalCopy);
    assert!(!mounted.select(Some(3), false, false));

    let direct =
        HostReport::from_row(&owner, "shared", &row, &versions[2].text, false, false).unwrap();
    assert!(!direct.follows(&versions[2].text));
}

#[test]
fn previous_pages_and_unavailable_forms_never_become_files_or_open_the_live_page() {
    let owner = owner("alpha");
    let mut history = History::default();
    let mut row = document("<html><body><a href='https://old.invalid'>old</a></body></html>");
    row["type"] = json!("html_form");
    row["read_only"] = json!(true);
    capture(&owner, &row, &mut history);
    row["version"] = json!(2);
    row["content"] = json!("<html><body><a href='https://new.invalid'>new</a></body></html>");
    let mut page = capture(&owner, &row, &mut history);
    assert_eq!(page.action(true, false), ReportOpen::Page);
    assert_eq!(page.action(false, false), ReportOpen::Unavailable);
    assert_eq!(page.action(true, true), ReportOpen::Unavailable);
    assert!(!page.select(Some(1), true, true));
    assert_eq!(page.action(true, false), ReportOpen::Unavailable);
    assert!(!page.select(Some(2), true, false));
    assert_eq!(page.action(false, false), ReportOpen::Unavailable);
    assert!(page.select(Some(2), true, true));
    assert_eq!(page.action(true, false), ReportOpen::Page);

    let raw = "<form><input name='choice'></form>";
    let form = ExternalOpenInput {
        mode: "report",
        artifact_id: "shared",
        artifact_type: Some("html_form"),
        content: raw,
        ..Default::default()
    };
    assert_eq!(
        resolve_external_open_action(&form),
        ExternalOpenAction::OpenHtmlInBrowser {
            artifact_id: "shared".into()
        }
    );
    // The organization viewer explicitly supplies no Host identifier.
    let local = ExternalOpenInput {
        mode: "report",
        title: "Notes",
        is_html: true,
        content: raw,
        canvas_key: "standalone",
        ..Default::default()
    };
    assert_eq!(
        resolve_external_open_action(&local),
        ExternalOpenAction::MaterializeAndOpen {
            artifact_id: "panel-standalone".into(),
            file_name: "Notes.html".into(),
            content: raw.into()
        }
    );
}

#[test]
fn history_budget_covers_automatic_revisions_manual_edits_and_other_documents() {
    let mut history = History::default();
    let a = CanvasKey::local();
    let b = CanvasKey::local();
    let half = SharedString::from("a".repeat(HISTORY_BYTES / 2).as_str());
    history.record(&a, Some("one".into()), half.clone(), false);
    history.record(&b, None, half, false);
    assert!(history.versions(&a).is_empty());
    assert_eq!(history.versions(&b).len(), 1);
    assert!(history.bytes <= HISTORY_BYTES);
    let oversized = SharedString::from("b".repeat(HISTORY_BYTES + 1).as_str());
    assert_eq!(history.record(&b, None, oversized, false), None);
    assert!(history.versions(&b).is_empty());
    assert_eq!(history.bytes, 0);
    for _ in 0..=HISTORY_COUNT {
        history.record(&a, None, "tiny".into(), false);
    }
    let kept = history.versions(&a);
    assert_eq!(kept.len(), HISTORY_COUNT);
    assert_eq!(kept[0].number, 2);
    assert_eq!(kept.last().unwrap().number, HISTORY_COUNT + 1);
}
