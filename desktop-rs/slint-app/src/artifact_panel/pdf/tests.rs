use super::*;
use serde_json::json;

#[test]
fn same_id_and_url_do_not_hide_revision_changes() {
    let original = json!({"artifact_id":"same","url":"/media/1","updated_at":7,"version":1});
    for key in [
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
