use clarp_core::attachments::*;
use serde_json::json;

#[test]
fn content_type_sniffs_before_trusting_the_extension() {
    assert_eq!(
        content_type("photo.txt", b"\x89PNG\r\n\x1a\nrest"),
        "image/png"
    );
    assert_eq!(content_type("scan.bin", b"%PDF-1.7"), "application/pdf");
    assert_eq!(content_type("notes.md", b"# hi"), "text/markdown");
    assert_eq!(
        content_type("blob", b"\x00\x01"),
        "application/octet-stream"
    );
}

#[test]
fn sending_waits_for_uploads_and_appends_paths() {
    let ready = json!({"id": "a", "path": "/data/up/x.png", "status": "ready"});
    let local = json!({"id": "b", "path": "/home/u/y.pdf"});
    let uploading = json!({"id": "c", "status": "uploading"});
    assert!(can_send(&[ready.clone(), local.clone()]));
    assert!(!can_send(&[ready.clone(), uploading.clone()]));
    assert_eq!(
        outbound_text("  look at these  ", &[ready.clone(), local]).as_deref(),
        Some("look at these /data/up/x.png /home/u/y.pdf")
    );
    assert_eq!(
        outbound_text("", &[ready]).as_deref(),
        Some("/data/up/x.png")
    );
    assert_eq!(outbound_text("hi", &[uploading]), None);
    assert_eq!(outbound_text("hi", &[]).as_deref(), Some("hi"));
}

const PNG: &str =
    "/home/example/.local/share/clarp-host/data/uploads/chat/u-0123456789abcdef01234567-shot.png";

#[test]
fn upload_caption_and_image_only() {
    let name = PNG.rsplit('/').next().unwrap();
    for caption in ["Look at this", ""] {
        let wire = outbound_text(caption, &[json!({"path":PNG})]).unwrap();
        let (shown, files) = uploaded_files(&wire);
        assert_eq!(shown, caption);
        assert_eq!(files[0].stored, name);
    }
}

#[test]
fn mixed_uploads_leave_only_prose_and_preserve_gallery_order() {
    for extension in [
        "m4a", "mp3", "wav", "pdf", "mp4", "mov", "zip", "txt", "bin",
    ] {
        let file = PNG.replace("shot.png", &format!("my-notes.{extension}"));
        let other = PNG.replace("shot.png", "café_(1).JPEG");
        let wire = format!("See {PNG} and {file} {other}");
        let (caption, files) = uploaded_files(&wire);
        assert_eq!(caption, "See and");
        assert_eq!(files[0].filename, "shot.png");
        assert_eq!(files[1].filename, format!("my-notes.{extension}"));
        assert_eq!(files[2].filename, "café_(1).JPEG");
        assert!(!caption.contains("/data/uploads/"));
    }
}

#[test]
fn invalid_paths_are_never_openable() {
    for text in [
        PNG.replace("/chat/", "/../"),
        PNG.replace("0123456789abcdef01234567", "x"),
        PNG.replace("shot.png", "file/other.txt"),
        "/tmp/shot.png".into(),
    ] {
        assert!(uploaded_file(&text).is_none());
    }
}
