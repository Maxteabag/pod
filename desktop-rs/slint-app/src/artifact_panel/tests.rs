use super::pdf::{TempDirGuard, decode_pdf_pngs, natural_page_number, render_pdf_pages};
use super::zoom::{ZOOM_MAX, ZOOM_MIN};
use super::*;
use serde_json::json;

#[test]
fn detects_pdf_and_image_file_artifacts() {
    let pdf_mime = json!({"type": "file", "mime_type": "application/pdf", "file_name": "brief"});
    let pdf_ext = json!({"type": "file", "file_name": "Report.PDF", "url": "/media/1"});
    let csv = json!({"type": "file", "mime_type": "text/csv", "file_name": "data.csv"});
    let html = json!({"type": "html_form", "title": "form.pdf"});
    let png = json!({"type": "file", "mime_type": "image/png", "file_name": "shot.png"});
    let svg = json!({"type": "file", "mime_type": "image/svg+xml", "file_name": "diagram.svg"});

    assert!(is_pdf_artifact(&pdf_mime));
    assert!(is_pdf_artifact(&pdf_ext));
    assert!(!is_pdf_artifact(&csv));
    assert!(!is_pdf_artifact(&html));
    assert!(is_image_file_artifact(&png));
    assert!(!is_image_file_artifact(&svg));
    assert!(!is_image_file_artifact(&pdf_mime));
    assert_eq!(kind_badge(&pdf_mime), "PDF");
    assert_eq!(kind_badge(&png), "IMAGE");
}

#[test]
fn panel_routing_keeps_every_artifact_inline_without_external_spawn() {
    let pdf = json!({"type": "file", "mime_type": "application/pdf", "file_name": "brief.pdf", "url": "/media/p"});
    let img = json!({"type": "file", "mime_type": "image/jpeg", "file_name": "photo.jpg", "url": "/media/i"});
    let html = json!({"type": "html_form", "read_only": true, "content": "<html><body>Hi</body></html>"});
    let doc = json!({"type": "document", "content": "# Hello"});
    let bin = json!({"type": "file", "mime_type": "application/zip", "file_name": "bundle.zip"});

    assert_eq!(panel_route_for_artifact(&pdf, false), PanelRoute::Pdf);
    assert_eq!(panel_route_for_artifact(&img, false), PanelRoute::ImageFile);
    assert_eq!(panel_route_for_artifact(&html, false), PanelRoute::Report);
    assert_eq!(panel_route_for_artifact(&doc, false), PanelRoute::Report);
    assert_eq!(panel_route_for_artifact(&bin, false), PanelRoute::Summary);
}

#[test]
fn natural_page_numbers_sort_numerically() {
    let mut paths = [
        PathBuf::from("/tmp/page-10.png"),
        PathBuf::from("/tmp/page-2.png"),
        PathBuf::from("/tmp/page-1.png"),
        PathBuf::from("/tmp/page-11.png"),
    ];
    paths.sort_by_key(|p| natural_page_number(p));
    let names: Vec<&str> = paths.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names, vec!["page-1.png", "page-2.png", "page-10.png", "page-11.png"]);
}

#[test]
fn invalid_pdf_bytes_return_clean_inline_error() {
    let err = render_pdf_pages(b"not a pdf", None).err().expect("invalid bytes should fail cleanly");
    assert!(err.contains("not a valid PDF"), "unexpected error: {err}");
}

#[test]
fn list_fingerprint_detects_session_selection_and_artifact_changes() {
    let a1 = json!({"artifact_id": "a1", "type": "report", "title": "Plan", "updated_at": "2026-12-04T01:00:00Z"});
    let a2 = json!({"artifact_id": "a1", "type": "report", "title": "Plan", "updated_at": "2026-12-04T01:05:00Z"});
    let fp_same1 = list_fingerprint("s1", "a1", std::slice::from_ref(&a1));
    let fp_same2 = list_fingerprint("s1", "a1", std::slice::from_ref(&a1));
    assert_eq!(fp_same1, fp_same2);
    assert_ne!(fp_same1, list_fingerprint("s2", "a1", std::slice::from_ref(&a1)));
    assert_ne!(fp_same1, list_fingerprint("s1", "", std::slice::from_ref(&a1)));
    assert_ne!(fp_same1, list_fingerprint("s1", "a1", std::slice::from_ref(&a2)));
}

#[test]
fn decode_pdf_pngs_parallel_preserves_page_order_and_numbers() {
    let dir = std::env::temp_dir().join(format!("clarp-pdf-decode-test-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempDirGuard(dir.clone());
    let mut paths = Vec::new();
    for idx in 0u32..5 {
        let img = image::RgbaImage::from_pixel(4 + idx, 6, image::Rgba([idx as u8 * 40, 100, 180, 255]));
        let png = clarp_core::media::png(&img).expect("encode test png");
        let path = dir.join(format!("page-{}.png", idx + 2));
        std::fs::write(&path, png).unwrap();
        paths.push(path);
    }
    let decoded = decode_pdf_pngs(&paths, 2).expect("parallel decode succeeds");
    let numbers: Vec<i32> = decoded.iter().map(|p| p.number).collect();
    let widths: Vec<f32> = decoded.iter().map(|p| p.width).collect();
    assert_eq!(numbers, vec![2, 3, 4, 5, 6]);
    assert_eq!(widths, vec![4.0, 5.0, 6.0, 7.0, 8.0]);
}

#[test]
fn artifact_zoom_normalization_and_labels() {
    assert_eq!(normalize_zoom(1.0), 1.0);
    assert_eq!(normalize_zoom(0.1), ZOOM_MIN);
    assert_eq!(normalize_zoom(9.0), ZOOM_MAX);
    assert_eq!(normalize_zoom(f32::NAN), 1.0);
    assert_eq!(normalize_zoom(1.1000001), 1.1);
    assert_eq!(zoom_label(1.0), "100%");
    assert_eq!(zoom_label(1.2), "120%");
    assert_eq!(zoom_label(0.7), "70%");
}

#[test]
fn extracts_web_and_file_line_range_citations_skipping_code_fences() {
    let md = "\
See [Slint Docs](https://docs.rs/slint/latest/slint/) and bare https://www.example.org/guide.
Also inspect [panes.rs](file:///var/tmp/repo/src/panes.rs#L120-L145) and file:///var/tmp/repo/README.md#L10.
Duplicate link: https://docs.rs/slint/latest/slint/

```rust
// Ignored inside fenced code block: https://ignored.example.com/foo
```
";
    let cits = extract_citations(md);
    assert_eq!(cits.len(), 4, "expected 4 unique citations: {cits:?}");
    assert_eq!(cits[0].kind, "web");
    assert_eq!(cits[0].label, "docs.rs");
    assert_eq!(cits[0].title, "Slint Docs");
    assert_eq!(cits[1].kind, "web");
    assert_eq!(cits[1].label, "example.org");
    assert_eq!(cits[1].target, "https://www.example.org/guide");
    assert_eq!(cits[2].kind, "file");
    assert_eq!(cits[2].label, "panes.rs:L120-L145");
    assert_eq!(cits[3].kind, "file");
    assert_eq!(cits[3].label, "README.md:L10");

    let parsed = parse_file_url("file:///var/tmp/my%20dir/panes.rs#L120-L145").expect("valid file url");
    assert_eq!(parsed.0, PathBuf::from("/var/tmp/my dir/panes.rs"));
    assert_eq!(parsed.1, Some((120, 145)));
}

#[test]
fn computes_unified_diff_between_canvas_revisions() {
    let (same, add0, del0) = compute_unified_diff("a\nb\n", "a\nb\n");
    assert!(same.is_empty());
    assert_eq!((add0, del0), (0, 0));

    let old = "line 1\nline 2\nline 3\nline 4\n";
    let new = "line 1\nline 2 edited\nline 3\nline 4\nline 5\n";
    let (lines, adds, dels) = compute_unified_diff(old, new);
    assert_eq!(adds, 2);
    assert_eq!(dels, 1);
    assert!(lines.iter().any(|l| l.kind == "hunk"));
    assert!(lines.iter().any(|l| l.kind == "del" && l.text.contains("line 2")));
    assert!(lines.iter().any(|l| l.kind == "add" && l.text.contains("line 2 edited")));
    assert!(lines.iter().any(|l| l.kind == "add" && l.text.contains("line 5")));
}

#[test]
fn formats_highlight_to_steer_prompt_and_extracts_excerpt() {
    let doc = "First intro paragraph.\n\nSecond paragraph with café details\nspanning two lines.\n\nThird paragraph.";
    let offset = doc.find("café").unwrap() + 2; // inside multi-byte UTF-8 char
    let excerpt = excerpt_around_offset(doc, offset);
    assert_eq!(excerpt, "Second paragraph with café details\nspanning two lines.");

    let prompt = format_steer_prompt("Design Brief", &excerpt, "Tighten this section.");
    assert!(prompt.contains("Regarding \"Design Brief\":"));
    assert!(prompt.contains("> Second paragraph with café details\n> spanning two lines."));
    assert!(prompt.ends_with("Tighten this section."));

    let empty_instr = format_steer_prompt("Brief", "Key line", "");
    assert!(empty_instr.contains("> Key line"));
    assert!(empty_instr.contains("Please revise this section in place:"));
}

#[test]
fn external_extension_mapping_covers_formats_and_disarms_executables() {
    use super::external::{build_external_filename, extension_for_artifact};

    assert_eq!(extension_for_artifact("report", "HTML", "", None, None, true, "<html>hi</html>"), "html");
    assert_eq!(extension_for_artifact("report", "REPORT", "", None, None, false, "<svg></svg>"), "svg");
    assert_eq!(extension_for_artifact("report", "REPORT", "", None, None, false, "# Notes"), "md");
    assert_eq!(extension_for_artifact("pdf", "PDF", "", Some("brief.pdf"), Some("application/pdf"), false, ""), "pdf");
    assert_eq!(extension_for_artifact("image", "IMAGE", "", Some("chart.png"), Some("image/png"), false, ""), "png");
    assert_eq!(extension_for_artifact("image", "IMAGE", "", None, Some("image/jpeg"), false, ""), "jpg");
    assert_eq!(extension_for_artifact("code", "JSON", "json", None, None, false, "{\"a\":1}"), "json");
    assert_eq!(extension_for_artifact("code", "CSV", "csv", None, None, false, "a,b\n1,2"), "csv");
    assert_eq!(extension_for_artifact("code", "YAML", "yaml", None, None, false, "k: v"), "yaml");
    assert_eq!(extension_for_artifact("table", "TABLE", "", None, None, false, "| a |\n|---|\n| 1 |"), "md");
    // Script/code languages must fall back to non-executable `.txt` for safe OS viewer opening.
    assert_eq!(extension_for_artifact("code", "SH", "sh", Some("deploy.sh"), None, false, "#!/bin/sh"), "txt");
    assert_eq!(extension_for_artifact("code", "RUST", "rust", None, None, false, "fn main() {}"), "txt");

    assert_eq!(extension_for_artifact("code", "RUST", "rust", None, None, false, "abc🎵"), "txt");
    assert_eq!(build_external_filename("øabc", None, "txt"), "øabc.txt");
    assert_eq!(build_external_filename("Quarterly Report", None, "md"), "Quarterly Report.md");
    assert_eq!(build_external_filename("Quarterly Report.md", None, "md"), "Quarterly Report.md");
    assert_eq!(build_external_filename("deploy.sh", None, "txt"), "deploy.sh.txt");
    assert_eq!(build_external_filename("../../etc/passwd", None, "txt"), "passwd.txt");
    assert_eq!(build_external_filename("-evil-flag", None, "md"), "evil-flag.md");
}

#[test]
fn materialize_external_file_validates_id_and_contains_path() {
    use super::external::materialize_external_file;

    let root = std::env::temp_dir().join(format!("clarp-ext-test-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).unwrap();
    let _guard = TempDirGuard(root.clone());

    for bad_id in ["", ".", "..", "../escape", "a/b", "a\\b", "bad\0id", "bad\nid"] {
        assert!(
            materialize_external_file(&root, bad_id, "notes.md", b"# hi").is_err(),
            "expected traversal/invalid artifact_id {bad_id:?} to be rejected"
        );
    }

    let ok_path = materialize_external_file(&root, "art-42", "../../report.md", b"# Clean Report")
        .expect("valid artifact materialization succeeds");
    assert!(ok_path.starts_with(root.join("artifacts")));
    assert_eq!(ok_path.file_name().and_then(|n| n.to_str()), Some("report.md"));
    assert_eq!(std::fs::read(&ok_path).unwrap(), b"# Clean Report");
}

#[test]
fn resolve_external_open_action_dispatches_html_cached_host_and_inline() {
    use super::external::{
        CopySource, DisplayedCopy, ExternalOpenAction, ExternalOpenInput,
        resolve_external_open_action, synthetic_panel_id,
    };

    // 1. HTML report -> opens in browser
    let html_action = resolve_external_open_action(&ExternalOpenInput {
        artifact_id: "rep-1",
        artifact_type: Some("html_form"),
        is_html: true,
        browser: true,
        mode: "report",
        content: "<!doctype html><h1>Hi</h1>",
        ..Default::default()
    });
    assert_eq!(
        html_action,
        ExternalOpenAction::OpenHtmlInBrowser {
            artifact_id: "rep-1".into()
        }
    );

    // 2. Cached PDF file -> opens cached local path directly
    let dir = std::env::temp_dir().join(format!("clarp-ext-dispatch-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempDirGuard(dir.clone());
    let cached_pdf = dir.join("brief.pdf");
    std::fs::write(&cached_pdf, b"%PDF-1.4").unwrap();
    let pdf_action = resolve_external_open_action(&ExternalOpenInput {
        artifact_id: "pdf-1",
        artifact_type: Some("file"),
        cached_path: Some(&cached_pdf),
        mode: "pdf",
        ..Default::default()
    });
    assert_eq!(pdf_action, ExternalOpenAction::OpenCachedFile { path: cached_pdf });

    // 3. Uncached binary file artifact -> routes to host artifact opener
    let uncached_file = resolve_external_open_action(&ExternalOpenInput {
        artifact_id: "file-9",
        artifact_type: Some("file"),
        mode: "pdf",
        content: "A file's summary must never become the file",
        ..Default::default()
    });
    assert_eq!(
        uncached_file,
        ExternalOpenAction::OpenHostArtifact {
            artifact_id: "file-9".into()
        }
    );

    // 4. Inline Markdown document -> materializes .md
    let md = DisplayedCopy {
        mode: "report".into(),
        kind: "REPORT".into(),
        title: "Design Doc".into(),
        content: "# Design\nHello".into(),
        ..Default::default()
    };
    let md_action = resolve_external_open_action(&ExternalOpenInput {
        artifact_id: "doc-7",
        artifact_type: Some("document"),
        mode: &md.mode,
        content: &md.content,
        ..Default::default()
    });
    assert_eq!(md_action, ExternalOpenAction::MaterializeAndOpen);
    assert_eq!(md.name(CopySource::LiveReport), "Design Doc.md");

    // 5. Expanded JSON code block (no artifact_id) -> safe synthetic id + .json
    let json = DisplayedCopy {
        mode: "code".into(),
        kind: "JSON".into(),
        title: "json".into(),
        language: "json".into(),
        content: "{\"ok\":true}".into(),
        ..Default::default()
    };
    let json_action = resolve_external_open_action(&ExternalOpenInput {
        mode: &json.mode,
        content: &json.content,
        ..Default::default()
    });
    assert_eq!(json_action, ExternalOpenAction::MaterializeAndOpen);
    assert_eq!(json.name(CopySource::Local), "json.json");
    assert_eq!(synthetic_panel_id("code:json:11", &json.title), "panel-code_json_11");

    // 6. List view -> None
    let list_action = resolve_external_open_action(&ExternalOpenInput {
        mode: "list",
        ..Default::default()
    });
    assert_eq!(list_action, ExternalOpenAction::None);
}

#[test]
fn external_copy_keeps_typed_names_and_disarms_host_page_metadata() {
    use super::external::{CopySource, DisplayedCopy};

    let mut copy = DisplayedCopy {
        mode: "report".into(),
        title: "Review.html".into(),
        content: format!("{}<SVG />", " ".repeat(1 << 20)).into(),
        ..Default::default()
    };
    assert_eq!(copy.name(CopySource::Local), "Review.svg");
    assert_eq!(copy.name(CopySource::LiveReport), "Review.txt");
    for name in ["../../report.html", "report.htm", "report.svg"] {
        copy.file_name = Some(name.to_owned());
        assert_eq!(copy.name(CopySource::LiveReport), "report.txt");
        assert_eq!(copy.name(CopySource::EditedReport), "Review.md");
    }
    copy.file_name = None;
    copy.mime_type = Some("text/html; charset=utf-8".into());
    assert_eq!(copy.name(CopySource::LiveReport), "Review.txt");
    assert_eq!(copy.name(CopySource::EditedReport), "Review.md");

    let mut diff = DisplayedCopy {
        title: "patch".into(),
        mode: "report".into(),
        kind: "CODE_CHANGE".into(),
        content: "-old\n+new".into(),
        ..Default::default()
    };
    assert_eq!(diff.name(CopySource::LiveReport), "patch.md");
    diff.mode = "code".into();
    diff.language = "diff".into();
    assert_eq!(diff.name(CopySource::Local), "patch.txt");
}

fn local_copy_ticket(engine: &clarp_engine::Engine) -> external::CopyTicket {
    external::CopyTicket::capture(engine, String::new(), external::CopySource::Local).unwrap()
}

#[test]
fn external_copy_hands_off_each_click_without_overwriting_an_open_revision() {
    use super::external::DisplayedCopy;

    let root = tempfile::tempdir().unwrap();
    let mut engine = history_tests::engine();
    CURRENT_CANVAS_KEY.with_borrow_mut(|slot| *slot = Some(canvas::CanvasKey::local()));
    let mut copy = DisplayedCopy {
        mode: "table".into(),
        title: "../../Notes".into(),
        content: "| Name |\n| --- |\n| Åsa |".into(),
        ..Default::default()
    };
    let original = copy.content.clone();
    let first = local_copy_ticket(&engine);
    let before = first.stage(root.path(), &copy).unwrap();
    let first_path = before.path.clone();
    assert!(!first_path.exists());
    assert_eq!(first_path.file_name().unwrap(), "Notes.md");

    // Edits and another explicit click on this document are independent.
    copy.content = "| Name |\n| --- |\n| José |".into();
    let second = local_copy_ticket(&engine);
    let after = second.stage(root.path(), &copy).unwrap();
    let second_path = after.path.clone();
    assert_ne!(first_path, second_path);
    // Standalone text must not depend on the selected chat or its credentials.
    engine.forget_credential();
    let mut opened = Vec::new();
    for (ticket, staged) in [(&second, after), (&first, before)] {
        assert!(
            ticket
                .handoff(&engine, Ok(staged), |path| {
                    opened.push(path.to_path_buf());
                    Ok(())
                })
                .unwrap()
        );
    }
    assert_eq!(opened, [second_path.clone(), first_path.clone()]);
    assert_eq!(std::fs::read(first_path).unwrap(), original.as_bytes());
    assert_eq!(
        std::fs::read(&second_path).unwrap(),
        copy.content.as_bytes()
    );

    // A late, identical write may neither publish nor unlink the first one.
    let duplicate = local_copy_ticket(&engine);
    let pending = duplicate.stage(root.path(), &copy).unwrap();
    assert_eq!(pending.path, second_path);
    viewer::clear_binding();
    let reopened = local_copy_ticket(&engine);
    assert!(reopened.current(&engine));
    assert!(
        !duplicate
            .handoff(&engine, Ok(pending), |_| panic!("retired click"))
            .unwrap()
    );
    assert_eq!(
        std::fs::read(&second_path).unwrap(),
        copy.content.as_bytes()
    );
    assert_eq!(
        std::fs::read_dir(second_path.parent().unwrap())
            .unwrap()
            .count(),
        1
    );

    let next = canvas::CanvasKey::local();
    CURRENT_CANVAS_KEY.with_borrow_mut(|slot| *slot = Some(next));
    assert!(!reopened.current(&engine));
    let other = local_copy_ticket(&engine)
        .stage(root.path(), &copy)
        .unwrap();
    assert_ne!(other.path, second_path);
    assert!(!other.path.exists());
    drop(other);
    CURRENT_CANVAS_KEY.with_borrow_mut(Option::take);
    viewer::clear_binding();
}

#[test]
fn external_copy_rechecks_the_original_message_pairing_and_drops_rejected_writes() {
    use super::external::DisplayedCopy;

    let root = tempfile::tempdir().unwrap();
    let mut engine = history_tests::engine();
    let replacement = history_tests::engine();
    let message = MessageContext {
        session: "writer".into(),
        message_id: "m1".into(),
        markdown: "private report".into(),
    };
    let key = viewer::chat_key(&engine, &message.session, &message.message_id).unwrap();
    let replaced = viewer::chat_key(&replacement, &message.session, &message.message_id).unwrap();
    assert_eq!(key.scope, replaced.scope);
    CURRENT_CANVAS_KEY.with_borrow_mut(|slot| *slot = Some(key));
    CURRENT_MESSAGE.with_borrow_mut(|slot| *slot = Some(message));
    let copy = DisplayedCopy {
        mode: "report".into(),
        title: "Message".into(),
        content: "private edit".into(),
        ..Default::default()
    };
    let ticket = local_copy_ticket(&engine);
    assert!(ticket.current(&engine));
    let pending = ticket.stage(root.path(), &copy).unwrap();
    let path = pending.path.clone();
    assert!(
        !ticket
            .handoff(&replacement, Ok(pending), |_| panic!("wrong pairing"))
            .unwrap()
    );
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        0
    );

    CURRENT_MESSAGE.with_borrow_mut(|slot| slot.as_mut().unwrap().message_id = "m2".into());
    assert!(!ticket.current(&engine));
    CURRENT_MESSAGE.with_borrow_mut(|slot| slot.as_mut().unwrap().message_id = "m1".into());
    engine.forget_credential();
    assert!(!ticket.current(&engine));
    CURRENT_CANVAS_KEY.with_borrow_mut(|slot| *slot = Some(replaced));
    let rebound = local_copy_ticket(&replacement);
    assert!(rebound.current(&replacement));
    assert_ne!(rebound.stage(root.path(), &copy).unwrap().path, path);
    CURRENT_MESSAGE.with_borrow_mut(Option::take);
    assert!(!rebound.current(&replacement));
    CURRENT_CANVAS_KEY.with_borrow_mut(Option::take);
    viewer::clear_binding();
}

#[test]
fn external_copy_does_not_dispatch_if_publication_fails() {
    let root = tempfile::tempdir().unwrap();
    let engine = history_tests::engine();
    CURRENT_CANVAS_KEY.with_borrow_mut(|slot| *slot = Some(canvas::CanvasKey::local()));
    let ticket = local_copy_ticket(&engine);
    let copy = external::DisplayedCopy {
        mode: "report".into(),
        title: "Notes".into(),
        content: "# Complete manuscript".into(),
        ..Default::default()
    };
    let staged = ticket.stage(root.path(), &copy).unwrap();
    let path = staged.path.clone();
    // The path becomes unavailable between the write and the UI turn.
    std::fs::create_dir(&path).unwrap();
    assert!(
        ticket
            .handoff(&engine, Ok(staged), |_| panic!("unpublished"))
            .is_err()
    );
    assert!(path.is_dir());
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    CURRENT_CANVAS_KEY.with_borrow_mut(Option::take);
    viewer::clear_binding();
}
