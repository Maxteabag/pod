use clarp_core::attachments::*;
use serde_json::json;

#[test]
fn content_type_sniffs_before_trusting_the_extension() {
    assert_eq!(content_type("photo.txt", b"\x89PNG\r\n\x1a\nrest"), "image/png");
    assert_eq!(content_type("scan.bin", b"%PDF-1.7"), "application/pdf");
    assert_eq!(content_type("notes.md", b"# hi"), "text/markdown");
    assert_eq!(content_type("blob", b"\x00\x01"), "application/octet-stream");
}

#[test]
fn sending_waits_for_uploads_and_appends_paths() {
    let ready = json!({"id": "a", "path": "/data/up/x.png", "status": "ready"});
    let local = json!({"id": "b", "path": "/home/u/y.pdf"});
    let uploading = json!({"id": "c", "status": "uploading"});
    assert!(can_send(&[ready.clone(), local.clone()]));
    assert!(!can_send(&[ready.clone(), uploading.clone()]));
    assert_eq!(outbound_text("  look at these  ", &[ready.clone(), local]).as_deref(),
               Some("look at these /data/up/x.png /home/u/y.pdf"));
    assert_eq!(outbound_text("", &[ready]).as_deref(), Some("/data/up/x.png"));
    assert_eq!(outbound_text("hi", &[uploading]), None);
    assert_eq!(outbound_text("hi", &[]).as_deref(), Some("hi"));
}

const PNG: &str = "/home/example/.local/share/clarp-host/data/uploads/chat/u-0123456789abcdef01234567-shot.png";

#[test]
fn upload_caption_and_image_only() {
    let name = PNG.rsplit('/').next().unwrap();
    for caption in ["Look at this", ""] {
        let wire = outbound_text(caption, &[json!({"path":PNG})]).unwrap();
        assert_eq!(uploaded_images(&wire, "chat"), (caption.into(), vec![name]));
    }
}

#[test]
fn upload_gallery_keeps_order_and_other_files() {
    let pdf = PNG.replace("shot.png", "notes.pdf");
    let other = PNG.replace("shot.png", "café_(1).JPEG");
    let wire = format!("Two images {PNG} {pdf} {other}");
    let (caption, files) = uploaded_images(&wire, "chat");
    assert_eq!(caption, format!("Two images {pdf}"));
    assert_eq!(files, [PNG, &other].map(|p| p.rsplit('/').next().unwrap()));
}

#[test]
fn upload_examples_code_and_other_sessions_stay_literal() {
    for text in [
        format!("See {PNG} for details"), format!("`{PNG}`"), format!("```sh\ncat {PNG}\n```"),
        format!("~~~~\n{PNG}"), format!("    {PNG}"), PNG.replace("/chat/", "/other/"),
        PNG.replace("0123456789abcdef01234567", "x"), PNG.replace("shot.png", "log.txt"),
        "/tmp/shot.png".into(),
    ] {
        assert_eq!(uploaded_images(&text, "chat"), (text.clone(), vec![]));
    }
}
