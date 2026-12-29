//! A software-rendered chat or a real native child on a private display.
//! CLARP_TEST_HTML_PATH lets the fake Host publish a local showcase as-is.

use super::*;
use crate::e2e::native_ui_checks::element;
use std::process::Command;

// A mounted child can still have a black/white initial surface. Capture
// without the pointer and wait for content inside the actual child bounds,
// excluding the rim, scrollbars and parent window. Save the verified frame.
fn capture(out: &str, name: &str, window: &crate::AppWindow, live: bool) -> bool {
    let raw = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "x11grab",
            "-draw_mouse",
            "0",
            "-video_size",
            "1440x900",
            "-i",
            &std::env::var("DISPLAY").unwrap(),
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .expect("capture the private display");
    assert!(
        raw.status.success(),
        "{}",
        String::from_utf8_lossy(&raw.stderr)
    );
    let image = image::RgbImage::from_raw(1440, 900, raw.stdout).expect("full display frame");
    if live {
        let b = crate::artifact_panel::test_preview_bounds(window);
        if b.width <= 32 || b.height <= 32 {
            return false;
        }
        let x = b.x as u32 + 16;
        let y = b.y as u32 + 16;
        let first = image.get_pixel(x, y);
        let painted = (y..y + b.height - 32)
            .any(|row| (x..x + b.width - 32).any(|col| image.get_pixel(col, row) != first));
        if !painted {
            return false;
        }
    }
    image
        .save(format!("{out}/{name}.png"))
        .expect("save display frame");
    check(true, &format!("captured {name}"));
    true
}

pub(in crate::e2e) fn inline_html_check(out: String, native: bool) {
    if native && std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() != Ok("1") {
        check(
            false,
            "a private display is required to click the native panel",
        );
        crate::e2e::finish();
        return;
    }
    let mut stages = load_chat("overview", &["inline-html"]);
    let chat = out.clone();
    let mut height = None;
    stages.extend::<Vec<Stage>>(vec![
        (
            "size chat",
            Box::new(move |app, window, _| {
                if native {
                    window
                        .window()
                        .set_size(slint::PhysicalSize::new(1440, 900));
                    window
                        .window()
                        .set_position(slint::PhysicalPosition::new(0, 0));
                }
                let theme =
                    std::env::var("CLARP_CHECK_THEME").unwrap_or_else(|_| "studio-dark".into());
                app.engine.borrow_mut().set_reading_theme(&theme);
                crate::pump();
                app.to_latest();
                true
            }),
        ),
        (
            "inline snapshot",
            Box::new(move |_, window, elapsed| {
                let Some(item) = card(window, "inline-budget") else {
                    return false;
                };
                let Some(node) = element("html-card:inline-budget") else {
                    return false;
                };
                let bridge = window.global::<ArtifactBridge>();
                let light = window.global::<crate::Palette>().get_light();
                let epoch = bridge.get_preview_epoch();
                if !bridge.invoke_html_settled(item.html_key.clone(), light, epoch)
                    && elapsed < Duration::from_secs(10)
                {
                    height = Some(node.size().height);
                    return false;
                }
                let image = bridge.invoke_html_image(item.html_key, light, epoch);
                check(
                    (image.size().width, image.size().height) == (1280, 960),
                    "the chat has a double resolution snapshot",
                );
                check(
                    height.is_none_or(|h| (node.size().height - h).abs() < 1.),
                    "pixels preserve the measured row",
                );
                check(
                    !crate::panel_webview::is_alive() && opened().is_empty(),
                    "preview did not open a live page",
                );
                true
            }),
        ),
        (
            "click preview",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let Some(node) = element("html-card:inline-budget") else {
                    return false;
                };
                if native {
                    capture(&chat, "inline", window, false);
                } else {
                    shot(&chat, "inline");
                }
                let p = node.absolute_position();
                let s = node.size();
                let (x, y) = (p.x + s.width / 2., p.y + s.height / 2.);
                if native {
                    check(
                        Command::new("xdotool")
                            .args([
                                "mousemove",
                                &(x as i32).to_string(),
                                &(y as i32).to_string(),
                                "click",
                                "1",
                            ])
                            .status()
                            .is_ok_and(|s| s.success()),
                        "click the preview once",
                    );
                } else {
                    headless::click(x, y);
                }
                true
            }),
        ),
        (
            "live panel",
            Box::new(move |_, window, elapsed| {
                let panel = window.global::<crate::ArtifactPanelBridge>();
                if !panel.get_open()
                    || (native && !panel.get_webview_active())
                    || elapsed < Duration::from_millis(500)
                    || (native && !capture(&out, "live", window, true))
                {
                    return false;
                }
                check(
                    crate::artifact_panel::current_id() == "inline-budget"
                        && panel.get_mode() == "report",
                    "one click opened the same HTML artifact beside the chat",
                );
                if native {
                    check(
                        crate::panel_webview::is_alive(),
                        "the native web view is mounted",
                    );
                }
                true
            }),
        ),
    ]);
    run_stages(stages);
}
