use super::*;
use serde_json::json;

#[test]
fn same_id_and_url_do_not_hide_revision_changes() {
    let original = json!({"artifact_id":"same","url":"/media/1","updated_at":7,"version":1});
    for key in [
        "asset_id",
        "agent_id",
        "updated_at",
        "version",
        "revision",
        "sha256",
        "size_bytes",
        "content_sha256",
        "etag",
    ] {
        let mut changed = original.clone();
        changed[key] = json!("7");
        assert_ne!(revision(&original), revision(&changed));
    }
    let mut changed = original.clone();
    changed["summary"] = json!("a new caption");
    assert_eq!(revision(&original), revision(&changed));
}

#[test]
fn old_ticket_and_out_of_order_completions_cannot_win() {
    let first = Arc::new(());
    let old = Arc::downgrade(&first);
    assert!(accepts(
        &first,
        &old,
        Stage::Downloading,
        Stage::Downloading
    ));
    assert!(!accepts(&first, &old, Stage::Rendering, Stage::Downloading));
    assert!(!accepts(&first, &old, Stage::Ready, Stage::Rendering));
    assert!(!accepts(&first, &old, Stage::Failed, Stage::Rendering));
    drop(first);
    let again = Arc::new(());
    assert_eq!(old.strong_count(), 0);
    assert!(!accepts(&again, &old, Stage::Rendering, Stage::Rendering));
}

#[test]
fn reads_have_distinct_transport_keys_and_unchanged_http_targets() {
    let source = "/media/doc%23x?a=2&b=6#page=3";
    let base = url::Url::parse("https://host.invalid/base/").unwrap();
    let resolve = || clarp_core::endpoint::resolve(&base, &request_path(source)).unwrap();
    let mut a = resolve();
    let b = resolve();
    assert_ne!(a, b);
    a.set_fragment(None);
    assert_eq!(
        a.as_str(),
        "https://host.invalid/base/media/doc%23x?a=2&b=6"
    );
}

#[test]
fn private_files_are_disjoint_and_follow_their_preview() {
    let a = LocalFile::save("../../same.pdf", b"%PDF-new").unwrap();
    let b = LocalFile::save("../../same.pdf", b"%PDF-late").unwrap();
    assert_ne!(a.path, b.path);
    assert_eq!(std::fs::read(&a.path).unwrap(), b"%PDF-new");
    let old = b.path.clone();
    drop(b);
    assert!(!old.exists());
    assert!(a.path.exists());
    assert!(LocalFile::save("x.desktop", b"[Desktop Entry]").is_none());
}

fn visit(kind: Kind, stage: Stage, bytes: Option<&[u8]>) -> Active {
    let engine = history_tests::engine();
    Active {
        selection: Rc::new(Selection {
            id: "file".into(),
            kind,
            session: String::new(),
            url: "/same".into(),
            name: "../../brief".into(),
            revision: revision(&json!({"type":"file","version":1})).map(Clone::clone),
            pairing: engine.transcript_image_pairing("").unwrap(),
            scope: Some("peer".into()),
            keeper: None,
        }),
        ticket: Arc::new(()),
        stage,
        bytes: bytes.map(|b| Arc::new(b.to_vec())),
        file: None,
    }
}

#[test]
fn preview_originals_share_a_byte_budget_and_keep_the_latest_file() {
    let active = visit(Kind::Pdf, Stage::Ready, None);
    PDF_CACHE.with_borrow_mut(|c| c.clear());
    let add = |id: &str, capacity: usize| {
        let mut selection = (*active.selection).clone();
        selection.id = id.to_owned();
        let mut bytes = Vec::with_capacity(capacity);
        bytes.extend_from_slice(b"%PDF");
        let value = Cached {
            selection: Rc::new(selection),
            file: None,
            bytes: Arc::new(bytes),
            preview: Preview::Pdf { pages: vec![], total: 1, truncated: false },
        };
        value.remember(64);
        Arc::downgrade(&value.bytes)
    };
    let first = add("one", 32);
    let second = add("two", 32);
    PDF_CACHE.with_borrow_mut(|c| assert!(c.get("one").is_some()));
    let third = add("three", 32);
    assert!(first.upgrade().is_some() && third.upgrade().is_some());
    assert!(second.upgrade().is_none());
    let huge = add("big", 96);
    assert!(first.upgrade().is_none() && third.upgrade().is_none());
    assert!(huge.upgrade().is_some());
    let latest = add("last", 16);
    assert!(huge.upgrade().is_none());
    trim_caches(false);
    assert!(latest.upgrade().is_none());
}

#[test]
fn external_preview_survives_failed_render_close_and_lru_eviction_without_reading_edits() {
    let root = tempfile::tempdir().unwrap();
    let original = b"%PDF-original";
    for stage in [Stage::Failed, Stage::Ready] {
        let mut active = visit(Kind::Pdf, stage, Some(original));
        active.file = LocalFile::save(&active.selection.name, original);
        let path = active.file.as_ref().unwrap().path.clone();
        std::fs::write(&path, b"%PDF-modified").unwrap();
        if stage == Stage::Ready {
            let cached = Cached {
                selection: active.selection.clone(),
                file: active.file.clone(),
                bytes: active.bytes.clone().unwrap(),
                preview: Preview::Pdf { pages: vec![], total: 1, truncated: false },
            };
            PDF_CACHE.with_borrow_mut(|c| c.insert(cached.selection.id.clone(), cached));
        }
        let OpenAction::Copy(ticket, selection, bytes) = begin_open(&active) else { panic!() };
        assert!(Arc::ptr_eq(&bytes, active.bytes.as_ref().unwrap()));
        ACTIVE.with_borrow_mut(|slot| *slot = Some(active));
        retire();
        if stage == Stage::Ready {
            assert!(path.exists());
            PDF_CACHE.with_borrow_mut(|cache| {
                let mut next = cache.get(&selection.id).unwrap().clone();
                next.file = None;
                for index in 0..8 {
                    cache.insert(index.to_string(), next.clone());
                }
                assert!(!cache.contains_key(&selection.id));
            });
        }
        assert!(!path.exists());
        trim_caches(false);
        assert_eq!(ticket.strong_count(), 0);
        let staged = stage_copy(root.path(), &selection, &bytes);
        let mut launched = None;
        assert!(!staged.as_ref().unwrap().staged.path.exists());
        let approved = approve_open(&ticket, |s| s == selection.as_ref());
        finish_open(&approved, staged, |target| {
            launched = Some(target.to_path_buf());
            Ok(())
        }).unwrap();
        cancel_open();
        // The application only reads the name after the opener returned.
        let launched = launched.unwrap();
        assert_ne!(launched, path);
        assert_eq!(launched.file_name().unwrap(), "brief.pdf");
        assert_eq!(std::fs::read(&launched).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&launched).unwrap().permissions().mode() & 0o077, 0);
        }
    }
}

#[test]
fn external_preview_uses_the_full_content_and_owner_even_for_extensionless_images() {
    let root = tempfile::tempdir().unwrap();
    let active = visit(Kind::Image, Stage::Rendering, Some(b"\x89PNG\r\n\x1a\nA"));
    let OpenAction::Copy(ticket, selection, bytes) = begin_open(&active) else { panic!() };
    let staged = stage_copy(root.path(), &selection, &bytes);
    let first = staged.as_ref().unwrap().staged.path.clone();
    finish_open(&approve_open(&ticket, |_| true), staged, |_| Ok(())).unwrap();
    std::fs::write(&first, b"edited externally").unwrap();
    let fresh_copy = stage_copy(root.path(), &selection, &bytes).unwrap();
    let fresh = fresh_copy.staged.publish().unwrap();
    assert_ne!(fresh, first);
    assert_eq!(std::fs::read(&fresh).unwrap(), *bytes);
    assert_eq!(std::fs::read(&first).unwrap(), b"edited externally");
    let second = stage_copy(root.path(), &selection, &Arc::new(b"\x89PNG\r\n\x1a\nB".to_vec())).unwrap();
    let mut other = (*selection).clone();
    other.scope = Some("primary".into());
    let third = stage_copy(root.path(), &other, &bytes).unwrap();
    let digest = |p: &Path| p.parent().unwrap().file_name().unwrap().to_owned();
    assert_eq!(first.file_name().unwrap(), "brief.png");
    assert_eq!(digest(&first).len(), 64);
    assert_eq!(digest(&first), digest(&fresh));
    assert_ne!(digest(&first), digest(&second.staged.path));
    assert_ne!(digest(&first), digest(&third.staged.path));
    assert!(stage_copy(root.path(), &selection, &Arc::new(b"#!invalid".to_vec())).is_err());
    cancel_open();
}

#[test]
fn external_preview_rejects_previous_visit_and_revocation_and_allows_retry() {
    let root = tempfile::tempdir().unwrap();
    let active = visit(Kind::Pdf, Stage::Ready, Some(b"%PDF-ready"));
    let OpenAction::Copy(old, source, bytes) = begin_open(&active) else { panic!() };
    let stale = stage_copy(root.path(), &source, &bytes);
    let stale_path = stale.as_ref().unwrap().dir.path().to_owned();
    let grant = approve_open(&old, |_| true);
    cancel_open();
    let again = Active { ticket: Arc::new(()), ..active };
    let OpenAction::Copy(new, _, _) = begin_open(&again) else { panic!() };
    assert_eq!(approve_open(&old, |_| true).strong_count(), 0);
    finish_open(&grant, stale, |_| panic!("previous visit")).unwrap();
    assert!(!stale_path.exists());
    assert!(pending_open(&new).is_some());
    let revoked = stage_copy(root.path(), &source, &bytes);
    let path = revoked.as_ref().unwrap().dir.path().to_owned();
    finish_open(&approve_open(&new, |_| false), revoked, |_| panic!("revoked")).unwrap();
    assert!(!path.exists());
    assert!(pending_open(&new).is_none());
    assert!(matches!(begin_open(&again), OpenAction::Copy(..)));
    assert!(finish_open(&approve_open(&new, |_| true), Err("disk full".into()), |_| panic!()).is_err());
    cancel_open();
    assert!(matches!(begin_open(&again), OpenAction::Copy(..)));
    cancel_open();
}

#[test]
fn external_preview_joins_a_pending_download_and_retries_a_failed_read() {
    let mut active = visit(Kind::Pdf, Stage::Downloading, None);
    let ticket = Arc::downgrade(&active.ticket);
    assert!(matches!(begin_open(&active), OpenAction::Wait));
    assert!(pending_open(&ticket).is_some());
    cancel_open();
    active.stage = Stage::Failed;
    assert!(matches!(begin_open(&active), OpenAction::Retry(..)));
    assert!(matches!(begin_open(&active), OpenAction::Wait));
    drop(active);
    assert!(selected(&ticket, Stage::Downloading).is_none());
    assert!(pending_open(&ticket).is_some());
    cancel_open();
}

#[test]
fn external_preview_refuses_an_edited_staging_file() {
    let root = tempfile::tempdir().unwrap();
    let active = visit(Kind::Pdf, Stage::Failed, Some(b"%PDF-original"));
    let OpenAction::Copy(ticket, selection, bytes) = begin_open(&active) else { panic!() };
    let copy = stage_copy(root.path(), &selection, &bytes).unwrap();
    let folder = copy.staged.path.parent().unwrap().to_owned();
    let staging = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    std::fs::write(staging, b"%PDF-modified").unwrap();
    let grant = approve_open(&ticket, |_| true);
    assert!(finish_open(&grant, Ok(copy), |_| panic!("modified")).is_err());
    assert!(!folder.exists());
    cancel_open();
}
