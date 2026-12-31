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

#[test]
fn a_file_that_has_only_a_title_is_called_by_it_with_the_extension_of_its_type() {
    for (title, kind, name) in [
        ("Floor plan", "image/png", "Floor plan.png"),
        ("Floor plan.PNG", "image/png", "Floor plan.PNG"),
        ("Harbour.jpeg", "image/jpeg", "Harbour.jpeg"),
        ("Version 1.2", "application/pdf", "Version 1.2.pdf"),
        ("notes.txt", "application/pdf", "notes.txt.pdf"),
        ("Table", "text/csv; charset=utf-8", "Table.csv"),
        ("Harbour walk", "audio/mpeg", "Harbour walk.mp3"),
        ("Harbour walk.opus", "audio/ogg", "Harbour walk.opus"),
        ("Film", "VIDEO/MP4", "Film.mp4"),
        ("model.bin", "application/octet-stream", "model.bin"),
        ("Model", "", "Model"),
        ("  ", "image/png", "artifact.png"),
        (" Plan ", "text/markdown", "Plan.md"),
    ] {
        assert_eq!(file_name(title, kind), name, "{title}");
    }
}
