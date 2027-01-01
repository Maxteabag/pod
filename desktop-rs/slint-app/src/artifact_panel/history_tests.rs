//! Whose document is on the panel, and what may be done with it. No network,
//! native windows or OS openers.
use clarp_engine::{Config, Engine};
use serde_json::{Value, json};
use slint::SharedString;

use super::canvas::CanvasKey;
use super::external::{ExternalOpenAction, ExternalOpenInput, resolve_external_open_action};
use super::viewer::{
    HostReport, Owner, Recipient, ReportOpen, artifact_recipient, chat_key, clear_binding,
    message_current, propose_chat, recipient,
};
use super::{CURRENT_CANVAS_KEY, CURRENT_ID, CURRENT_MESSAGE, MessageContext};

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
        agent: "reviewer-id",
    }
}

fn capture(owner: &Owner<'_>, row: &Value) -> HostReport {
    let source = SharedString::from(row["content"].as_str().unwrap());
    let page = row["type"] == "html_form";
    HostReport::from_row(owner.key("shared", row).unwrap(), row, &source, page, true)
}

#[test]
fn the_same_id_and_address_are_not_the_same_document() {
    let a = owner("alpha");
    let b = owner("beta");
    let first = capture(&a, &document("[A](https://a.invalid)"));
    let second = capture(&b, &document("[A](https://a.invalid)"));
    assert!(first.key != second.key);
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

pub(super) fn engine() -> Engine {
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
}

#[test]
fn retained_message_and_manual_edits_require_the_opening_chat_and_pairing() {
    let mut original = engine();
    let replacement = engine();
    let mut ctx = MessageContext {
        session: "reviewer".into(),
        message_id: "reply-1".into(),
        markdown: "Original answer".into(),
    };
    let key = chat_key(&original, &ctx.session, &ctx.message_id).unwrap();
    ctx.markdown = "Private draft — reworked answer".into();
    assert!(message_current(&original, &key, &ctx));
    assert!(!message_current(&replacement, &key, &ctx));
    assert!(!message_current(&original, &CanvasKey::local(), &ctx));
    for session in ["other", "@missing/reviewer", "artifact:panel", ""] {
        ctx.session = session.into();
        assert!(!message_current(&original, &key, &ctx));
    }
    ctx.session = "reviewer".into();
    ctx.message_id = "reply-2".into();
    assert!(!message_current(&original, &key, &ctx));
    ctx.message_id = "reply-1".into();
    original.set_base_url("https://other.invalid");
    assert!(!message_current(&original, &key, &ctx));
    original.forget_credential();
    assert!(chat_key(&original, &ctx.session, &ctx.message_id).is_none());
}

#[test]
fn standalone_confirmation_is_bound_to_the_document_and_never_a_stale_source_fallback() {
    let original = engine();
    let replacement = engine();
    let local = CanvasKey::local();
    CURRENT_CANVAS_KEY.with(|k| *k.borrow_mut() = Some(local.clone()));
    propose_chat(&original, "opener");
    let proposed = recipient(&original);
    assert!(proposed == Some(Recipient::Proposed("opener".into(), local)));
    assert!(recipient(&replacement).is_none());
    CURRENT_CANVAS_KEY.with(|k| *k.borrow_mut() = Some(CanvasKey::local()));
    assert!(recipient(&original) != proposed);

    // A real message in another pane always outranks the opener. Losing
    // the pairing or the row must not fall back to that proposed chat.
    let key = chat_key(&original, "writer", "m1").unwrap();
    CURRENT_CANVAS_KEY.with(|k| *k.borrow_mut() = Some(key));
    CURRENT_MESSAGE.with(|m| {
        *m.borrow_mut() = Some(MessageContext {
            session: "writer".into(),
            message_id: "m1".into(),
            markdown: "Review these figures".into(),
        })
    });
    assert!(recipient(&original) == Some(Recipient::Source("writer".into())));
    assert!(recipient(&replacement).is_none());
    CURRENT_MESSAGE.with(|m| m.borrow_mut().take());
    CURRENT_ID.with(|id| *id.borrow_mut() = "missing".into());
    assert!(original.form_owner("missing").is_none());
    assert!(recipient(&original).is_none());
    CURRENT_ID.with(|id| id.borrow_mut().clear());
    CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().take());
    clear_binding();
    assert!(recipient(&original).is_none());
}

#[test]
fn revision_and_audio_require_the_artifact_owner_and_its_actual_send_route() {
    let original = engine();
    let replacement = engine();
    let row = document("Private report");
    let source = Owner::from_engine(&original, &original, &row);
    let key = source.key("shared", &row).unwrap();
    let target = |engine: &Engine, owner: &Owner<'_>, row: &Value| {
        artifact_recipient(engine, &key, owner, "shared", row)
    };
    assert_eq!(
        target(&original, &source, &row).as_deref(),
        Some("reviewer")
    );
    // Even a matching row and captured owner cannot authorize a different
    // engine's route to the same session at the very same URL.
    assert_eq!(target(&replacement, &source, &row), None);
    let other_pairing = Owner::from_engine(&replacement, &replacement, &row);
    assert_eq!(target(&replacement, &other_pairing, &row), None);
    let other_agent = Owner {
        agent: "new-reviewer-id",
        ..Owner::from_engine(&original, &original, &row)
    };
    assert_eq!(target(&original, &other_agent, &row), None);
    let mut changed = document("New revision");
    changed["version"] = json!(2);
    assert_eq!(
        target(&original, &source, &changed).as_deref(),
        Some("reviewer")
    );
    for session in ["another-agent", "@alpha/reviewer", "artifact:panel", ""] {
        changed["session"] = json!(session);
        assert_eq!(target(&original, &source, &changed), None);
    }
    let peer = Owner {
        server: "alpha",
        ..Owner::from_engine(&original, &replacement, &row)
    };
    changed["session"] = json!("@alpha/reviewer");
    let peer_key = peer.key("shared", &changed).unwrap();
    assert_eq!(
        artifact_recipient(&original, &peer_key, &peer, "shared", &changed),
        None
    );
}

#[test]
fn replacing_a_pairing_at_the_same_address_is_another_document() {
    let first = engine();
    let replacement = engine();
    let authority = |engine: &Engine| Owner {
        pairing: Some(engine.media_pairing_for("").unwrap()),
        ..owner("alpha")
    };
    let row = document("same bytes");
    let original = capture(&authority(&first), &row);
    let again = capture(&authority(&first), &row);
    let replaced = capture(&authority(&replacement), &row);
    assert!(original.key == again.key);
    assert!(original.key != replaced.key);
    assert!(!original.matches(&replaced.key, &row));
}

#[test]
fn version_and_bytes_both_matter_and_what_was_written_is_never_the_live_document() {
    let owner = owner("alpha");
    let mut row = document("[old](https://old.invalid)");
    let first = capture(&owner, &row);
    row["title"] = json!("Better notes");
    row["updated_at"] = json!(0);
    assert!(first.matches(&first.key, &row));
    row["version"] = json!("1");
    assert!(!first.matches(&first.key, &row));
    let typed = capture(&owner, &row);
    row["content"] = json!("[new](https://new.invalid)");
    assert!(!typed.matches(&typed.key, &row));

    let mounted = capture(&owner, &row);
    let source = SharedString::from("[new](https://new.invalid)");
    assert!(mounted.follows(&source) && mounted.is_its_text());
    assert!(!mounted.follows(&"[old](https://old.invalid)".into()));
    assert_eq!(mounted.action(true, false), ReportOpen::Host);
    assert_eq!(mounted.action(false, false), ReportOpen::Unavailable);
    // What the person wrote is opened as a copy, whatever became of the row.
    assert_eq!(mounted.action(false, true), ReportOpen::LocalCopy);
    let direct = HostReport::from_row(owner.key("shared", &row).unwrap(), &row, &source, false, false);
    assert!(!direct.follows(&source));
}

/// Only where the source is the artifact's own text can it be written anew.
#[test]
fn a_page_and_a_projection_are_not_the_artifacts_text() {
    let owner = owner("alpha");
    let row = document("# Two herons");
    assert!(capture(&owner, &row).is_its_text());
    let drawn = HostReport::from_row(owner.key("shared", &row).unwrap(), &row, &"Two herons".into(), false, true);
    assert!(!drawn.is_its_text());
    let mut page = document("<p>Two herons</p>");
    page["type"] = json!("html_form");
    assert!(!capture(&owner, &page).is_its_text());
    let mut omitted = document("# Two herons");
    omitted.as_object_mut().unwrap().remove("content");
    let waiting = HostReport::from_row(owner.key("shared", &omitted).unwrap(), &omitted, &"".into(), false, true);
    assert!(!waiting.is_its_text());
}

#[test]
fn pages_and_unavailable_forms_never_become_files_or_open_the_live_page() {
    let owner = owner("alpha");
    let mut row = document("<html><body><a href='https://new.invalid'>new</a></body></html>");
    row["type"] = json!("html_form");
    row["read_only"] = json!(true);
    let page = capture(&owner, &row);
    assert_eq!(page.action(true, false), ReportOpen::Page);
    assert_eq!(page.action(false, false), ReportOpen::Unavailable);
    assert_eq!(page.action(true, true), ReportOpen::Unavailable);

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
    let copy = super::external::DisplayedCopy {
        mode: "report".into(),
        title: "Notes".into(),
        is_html: true,
        content: raw.into(),
        ..Default::default()
    };
    assert_eq!(
        resolve_external_open_action(&ExternalOpenInput {
            mode: &copy.mode,
            is_html: copy.is_html,
            content: &copy.content,
            ..Default::default()
        }),
        ExternalOpenAction::MaterializeAndOpen,
    );
    assert_eq!(copy.name(super::external::CopySource::Local), "Notes.html");
}
