use clarp_core::links::{agent_terminal_command, terminal_command};

#[test]
fn the_terminal_runs_this_desktop_as_the_bridge_to_the_hosts_terminal() {
    let command = agent_terminal_command("/opt/clarp/clarp-slint", "rachel", "https://host.example");
    assert_eq!(command, ["/opt/clarp/clarp-slint", "--agent-terminal", "rachel", "--host", "https://host.example"]);
    if cfg!(windows) {
        assert_eq!(terminal_command(false, "t", "w", &command), (command[0].clone(), command[1..].to_vec()));
        return;
    }
    let (launcher, arguments) = terminal_command(true, "Rachel — claude", "/work/project with spaces", &command);
    assert_eq!(launcher, "xdg-terminal-exec");
    assert_eq!(
        arguments,
        ["--dir=/work/project with spaces", "--title=Rachel — claude", "--", "/opt/clarp/clarp-slint", "--agent-terminal", "rachel", "--host", "https://host.example"]
    );
    let (fallback, arguments) = terminal_command(false, "t", "/w", &command);
    assert_eq!((fallback.as_str(), &arguments[..2]), ("x-terminal-emulator", &["-e".to_owned(), "/opt/clarp/clarp-slint".to_owned()][..]));
}

#[cfg(windows)]
#[test]
fn only_local_drive_paths_open() {
    use clarp_core::links::is_safe_opener_target;
    for name in ["CON.txt", "com1.png", "LPT².md", "NUL"] {
        assert_eq!(clarp_core::links::safe_cache_filename(name, "file"), format!("_{name}"));
    }
    let path = std::env::temp_dir().join(format!("pod report {}.txt", std::process::id()));
    std::fs::write(&path, "text").unwrap();
    assert!(is_safe_opener_target(path.canonicalize().unwrap().to_str().unwrap()));
    for denied in [r"\\server\share\a.txt", r"\\.\pipe\test", r"C:\folder\a:stream.txt", "file://server/share/x"] {
        assert!(!is_safe_opener_target(denied));
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn artifact_id_and_cache_paths_block_traversal_and_nul() {
    use clarp_core::links::{safe_cache_file_path, validate_artifact_id};
    use std::path::Path;

    for bad in ["", ".", "..", "../escape", "a/b", "a\\b", "a\0b", "x..y", "id\nnext"] {
        assert!(validate_artifact_id(bad).is_err(), "must reject {bad:?}");
        assert!(safe_cache_file_path(Path::new("/cache"), "artifacts", bad, "a.pdf", "doc.pdf").is_err());
    }
    assert!(validate_artifact_id("art_123-abc.v1").is_ok());
    // A story's video is saved the same way, whatever its Host names it.
    for (name, saved) in [("../../clip?v=1.mp4", "clip_v_1.mp4"), ("..", "story.mp4"), ("-flag.mp4", "flag.mp4")] {
        let video = safe_cache_file_path(Path::new("/cache"), "videos", "ok-id", name, "story.mp4").unwrap();
        assert_eq!(video.file_name().unwrap(), saved);
        assert!(video.starts_with("/cache/videos"));
    }
    let resolved = safe_cache_file_path(Path::new("/cache"), "artifacts", "art_123", "../../-evil.pdf", "doc.pdf").unwrap();
    assert!(resolved.starts_with(Path::new("/cache/artifacts")));
    assert_eq!(resolved.file_name().and_then(|n| n.to_str()), Some("evil.pdf"));
}

#[test]
fn a_copy_never_replaces_another_pairings_or_revisions_path() {
    use clarp_core::links::artifact_copy_path;
    use std::path::Path;

    let copy = |host, id, data| artifact_copy_path(Path::new("/cache"), host, id, "a.pdf", data);
    let first = copy("host-a", "clip", b"before").unwrap();
    assert_eq!(copy("host-a", "clip", b"before").unwrap(), first);
    assert_ne!(copy("host-b", "clip", b"before").unwrap(), first);
    assert_ne!(copy("host-a", "clip", b"after").unwrap(), first);
    assert_ne!(copy("host-ac", "lip", b"before").unwrap(), first);
    assert!(copy("host-a", "../clip", b"before").is_err());
    assert!(first.starts_with("/cache/artifacts"));
    assert_eq!(first.file_name().unwrap(), "a.pdf");
}

#[test]
fn opener_target_and_artifact_safety_reject_flags_schemes_and_executables() {
    use clarp_core::links::{
        WebViewNavigation, classify_webview_navigation, is_safe_openable_artifact,
        is_safe_opener_target,
    };

    for ok in ["https://example.com/a", "http://127.0.0.1:7690/x", "mailto:ops@example.com", if cfg!(windows) { r"C:\Temp\report.pdf" } else { "/tmp/report.pdf" }, if cfg!(windows) { "file:///C:/Temp/a.pdf" } else { "file:///tmp/a.pdf" }] {
        assert!(is_safe_opener_target(ok), "should allow {ok}");
    }
    for bad in [
        "",
        "   ",
        "--help",
        "-e",
        "javascript:alert(1)",
        "data:text/html,<script>",
        "ssh://host",
        "file://remote/share/a.exe",
        "relative/path.pdf",
        "https://example.com/\nfoo",
        "https://example.com/\0foo",
    ] {
        assert!(!is_safe_opener_target(bad), "must reject {bad:?}");
    }

    assert!(is_safe_openable_artifact("report.pdf", b"%PDF-1.7\n..."));
    assert!(is_safe_openable_artifact("clip.mp4", b"\x00\x00\x00\x18ftypmp42"));
    assert!(!is_safe_openable_artifact("evil.desktop", b"[Desktop Entry]\nExec=id"));
    assert!(!is_safe_openable_artifact("run.command", b"#!/bin/sh\nid"));
    assert!(!is_safe_openable_artifact("page.html", b"<html><script>alert(1)</script></html>"));
    assert!(!is_safe_openable_artifact("fake.txt", b"#!/bin/sh\nrm -rf ~"));
    assert!(!is_safe_openable_artifact("fake.pdf", b"\x7fELF\x02\x01\x01"));
    assert!(!is_safe_openable_artifact("fake.txt", b"[Desktop Entry]\nExec=id"));

    let allowed = "http://127.0.0.1:41234/form/abc123";
    assert_eq!(classify_webview_navigation(allowed, allowed), WebViewNavigation::Allow);
    assert_eq!(classify_webview_navigation("http://127.0.0.1:41234/form/abc123#sec", allowed), WebViewNavigation::Allow);
    assert_eq!(classify_webview_navigation("about:blank", allowed), WebViewNavigation::Allow);
    assert_eq!(classify_webview_navigation("https://docs.example.com", allowed), WebViewNavigation::OpenExternal);
    assert_eq!(classify_webview_navigation("http://127.0.0.1:41234/form/other", allowed), WebViewNavigation::OpenExternal);
    assert_eq!(classify_webview_navigation("file:///etc/passwd", allowed), WebViewNavigation::Deny);
    assert_eq!(classify_webview_navigation("javascript:alert(1)", allowed), WebViewNavigation::Deny);
    assert_eq!(classify_webview_navigation("data:text/html,hi", allowed), WebViewNavigation::Deny);
    assert_eq!(classify_webview_navigation("custom-app://launch", allowed), WebViewNavigation::Deny);
}

#[test]
fn the_side_panel_shows_the_page_inside_its_page_and_no_other() {
    use clarp_core::links::{WebViewNavigation, classify_webview_navigation};

    let here = "http://127.0.0.1:41234/form/abc123#panel";
    // WebKit asks about what stands in a frame too.
    assert_eq!(classify_webview_navigation("http://127.0.0.1:41234/form/abc123/inside", here), WebViewNavigation::Allow);
    for other in [
        "http://127.0.0.1:41234/form/other/inside",
        "http://127.0.0.1:41234/form/abc123inside",
        "http://127.0.0.1:41234/form/abc123/inside/more",
        "http://127.0.0.1:41234/form/abc123/submit",
        "http://127.0.0.1:41235/form/abc123/inside",
        "https://127.0.0.1:41234/form/abc123/inside",
    ] {
        assert_eq!(classify_webview_navigation(other, here), WebViewNavigation::OpenExternal, "{other}");
    }
    assert_eq!(classify_webview_navigation("about:srcdoc", here), WebViewNavigation::Deny);
}
