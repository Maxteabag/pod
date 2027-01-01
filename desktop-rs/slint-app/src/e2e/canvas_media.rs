//! Decode real attachments in Canvas on the isolated X11 display.

use clarp_core::chat_key::Session;
use std::{cell::RefCell, rc::Rc, time::Duration};

use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

use super::{Stage, check, control, requests, run_stages};
use crate::{ArtifactPanelBridge, artifact_panel};

thread_local! {
    static PROBE: RefCell<Value> = const { RefCell::new(Value::Null) };
}

/// What the page with a film or a recording said of it last.
pub(super) fn probed() -> Value {
    PROBE.with_borrow(Value::clone)
}

pub(super) fn forget_probe() {
    PROBE.set(Value::Null);
}

pub(crate) fn probe(value: &str) {
    if let Ok(value) = serde_json::from_str(value) {
        PROBE.set(value);
    }
}

fn screenshot(out: &str, name: &str) {
    if !super::shot_requested(name) {
        return;
    }
    let result = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "x11grab",
            "-draw_mouse",
            "0",
            "-video_size",
            "1280x800",
            "-i",
        ])
        .arg(std::env::var_os("DISPLAY").unwrap_or_default())
        .args(["-frames:v", "1", "-threads", "1"])
        .arg(format!("{out}/{name}.png"))
        .status();
    check(
        result.is_ok_and(|status| status.success()),
        &format!("captured {name} on X11"),
    );
}

fn attachment(id: &str, name: &str, path: &str, mime: &str) -> Value {
    json!({"artifact_id":id,"type":"file","session":"rachel","agent_id":"rachel",
        "status":"ready","version":"1","created_at":1728000000000_i64,
        "updated_at":1728000000000_i64,"title":name,"file_name":name,"url":path,
        "mime_type":mime,"summary":"Canvas attachment preview"})
}

fn matches_video_fixture(path: &std::path::Path) -> bool {
    let expected = std::env::var_os("CLARP_TEST_VIDEO").and_then(|path| std::fs::read(path).ok());
    std::fs::read(path)
        .ok()
        .zip(expected)
        .is_some_and(|(actual, expected)| actual == expected)
}

pub(super) const PLAY: &str = r#"
    const m = document.querySelector('video, audio');
    if (m?.paused) {
        m.muted = true;
        m.play().catch(() => {});
    }
    if (m) window.ipc.postMessage('canvas-probe '+JSON.stringify({
        duration: m.duration, position: m.currentTime, width: m.videoWidth,
        error: m.error?.code || 0
    }));
"#;

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "publish real Canvas attachments",
            Box::new(|app, window, _| {
                if app.engine.borrow().connection_state() != "live"
                    || !crate::panel_webview::is_supported(window)
                {
                    return false;
                }
                {
                    let mut engine = app.engine.borrow_mut();
                    engine
                        .settings_mut()
                        .set(clarp_core::prefs::IN_PANEL_WEBVIEW_KEY, "on");
                    engine.select(&Session::new("rachel"));
                }
                let rows = [
                    attachment(
                        "canvas-video",
                        "Rimfrostskraft-kort-v33.mp4",
                        "/media/playback-video",
                        "video/mp4",
                    ),
                    attachment(
                        "canvas-audio",
                        "Audio sample.mp3",
                        "/media/playback-audio",
                        "audio/mpeg",
                    ),
                    attachment(
                        "canvas-pdf",
                        "Reader.pdf",
                        "/media/reader.pdf",
                        "application/pdf",
                    ),
                    attachment(
                        "canvas-image",
                        "Image.png",
                        "/media/reader.png",
                        "image/png",
                    ),
                    json!({"artifact_id":"canvas-report","type":"html_form","session":"rachel","agent_id":"rachel",
                    "status":"ready","version":"1","read_only":true,
                    "title":"Canvas HTML report","content":"<!doctype html><h1>Canvas HTML report</h1><p>Embedded HTML preview</p>"}),
                ];
                check(
                    control(
                        "/__control/artifacts",
                        &json!({"session":"rachel","artifacts":rows}),
                    )
                    .is_ok(),
                    "the isolated Host accepted the Canvas fixtures",
                );
                app.engine.borrow_mut().load_artifacts_library();
                crate::pump();
                true
            }),
        ),
        (
            "open the MP4 in Canvas",
            Box::new(|app, window, _| {
                if app.engine.borrow().artifact_by_id("canvas-video").is_none() {
                    return false;
                }
                artifact_panel::open_artifact(app, window, "canvas-video");
                true
            }),
        ),
    ];
    let video_out = out.clone();
    stages.push((
        "decode a frame before capture",
        Box::new(move |_, _, _| {
            if artifact_panel::test_media_page(&format!("{{ {PLAY} }}")).is_none() {
                return false;
            }
            let ready = PROBE.with_borrow(|p| {
                p["duration"]
                    .as_f64()
                    .is_some_and(|duration| (duration - 12.).abs() < 0.25)
                    && p["position"]
                        .as_f64()
                        .is_some_and(|position| position > 0.4)
                    && p["width"] == 480
            });
            if !ready {
                return false;
            }
            let reads = requests("GET", "/media/playback-video");
            check(
                !reads.is_empty()
                    && reads.iter().all(|r| {
                        r["authorization"] == "Bearer probe-token"
                            && r["range"]
                                .as_str()
                                .is_some_and(|range| range.starts_with("bytes="))
                    }),
                "the app fetched authenticated ranges for the MP4",
            );
            screenshot(&video_out, "canvas-video");
            artifact_panel::test_media_page("document.querySelector('video').currentTime = 7;");
            PROBE.set(Value::Null);
            true
        }),
    ));
    stages.push((
        "download the original MP4 from Canvas",
        Box::new(|_, window, _| {
            let bridge = window.global::<ArtifactPanelBridge>();
            check(
                bridge.get_can_save_file(),
                "Canvas offers the original file for download",
            );
            bridge.invoke_export_action("download-original".into());
            true
        }),
    ));
    stages.push((
        "verify the download and open the MP4 externally",
        Box::new(|_, window, _| {
            let downloaded = clarp_core::dirs::downloads().join("Rimfrostskraft-kort-v33.mp4");
            if !matches_video_fixture(&downloaded) {
                return false;
            }
            check(true, "Download original saved all MP4 bytes in Downloads");
            window
                .global::<ArtifactPanelBridge>()
                .invoke_open_external();
            true
        }),
    ));
    stages.push((
        "verify the original file reached the system opener",
        Box::new(|_, _, _| {
            let recorded = std::env::var_os("CLARP_TEST_OPEN_URL")
                .and_then(|path| std::fs::read_to_string(path).ok())
                .unwrap_or_default();
            let matched = recorded
                .lines()
                .filter_map(|line| line.strip_prefix("file://"))
                .map(std::path::Path::new)
                .any(|path| {
                    path.extension().is_some_and(|extension| extension == "mp4")
                        && matches_video_fixture(path)
                });
            if !matched {
                return false;
            }
            check(
                true,
                "Open externally handed the complete .mp4 to the system opener",
            );
            true
        }),
    ));
    let video_socket = Rc::new(RefCell::new(None));
    let closed_socket = video_socket.clone();
    stages.push((
        "seek then switch from video to audio",
        Box::new(move |app, window, _| {
            let Some(old) = artifact_panel::test_media_page(&format!("{{ {PLAY} }}")) else {
                return false;
            };
            if !PROBE.with_borrow(|p| p["position"].as_f64().is_some_and(|position| position > 7.))
            {
                return false;
            }
            artifact_panel::open_artifact(app, window, "canvas-audio");
            let authority = old
                .trim_start_matches("http://")
                .split('/')
                .next()
                .unwrap_or_default();
            let address = authority.parse().expect("Canvas loopback socket address");
            video_socket.replace(Some(address));
            PROBE.set(Value::Null);
            true
        }),
    ));
    let audio_out = out.clone();
    stages.push((
        "play Canvas audio",
        Box::new(move |app, window, _| {
            artifact_panel::test_media_page(&format!("{{ {PLAY} }}"));
            if !PROBE.with_borrow(|p| {
                p["width"].is_null()
                    && p["position"]
                        .as_f64()
                        .is_some_and(|position| position > 0.4)
            }) {
                return false;
            }
            check(
                closed_socket.borrow().is_some_and(|address| {
                    std::net::TcpStream::connect_timeout(&address, Duration::from_millis(250))
                        .is_err()
                }),
                "switching Canvas artifacts revoked the video listener",
            );
            screenshot(&audio_out, "canvas-audio");
            artifact_panel::open_artifact(app, window, "canvas-pdf");
            true
        }),
    ));
    let pdf_out = out.clone();
    stages.push((
        "render Canvas PDF pages",
        Box::new(move |app, window, _| {
            let bridge = window.global::<ArtifactPanelBridge>();
            if bridge.get_pdf_pages().row_count() == 0 {
                return false;
            }
            screenshot(&pdf_out, "canvas-pdf");
            artifact_panel::open_artifact(app, window, "canvas-image");
            true
        }),
    ));
    let image_out = out.clone();
    stages.push((
        "render the Canvas image",
        Box::new(move |app, window, _| {
            let bridge = window.global::<ArtifactPanelBridge>();
            if bridge.get_images().row_count() == 0 {
                return false;
            }
            screenshot(&image_out, "canvas-image");
            artifact_panel::open_artifact(app, window, "canvas-report");
            true
        }),
    ));
    stages.push((
        "render the embedded Canvas report",
        Box::new(move |_, window, elapsed| {
            if !window.global::<ArtifactPanelBridge>().get_webview_active()
                || elapsed < Duration::from_secs(1)
            {
                return false;
            }
            screenshot(&out, "canvas-html");
            true
        }),
    ));
    run_stages(stages);
}
