//! Exercise direct animated-to-animated transitions while motion is off.
//! Each capture comes from the normal welcome screen against the fake Host.
use super::{Stage, check, live_checks, run_stages, shot};
use crate::{ChatLook, LiquidPrism, Palette};
use slint::{ComponentHandle, Image};
use std::time::Duration;

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "open welcome",
        Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            app.engine
                .borrow_mut()
                .with_panes(|panes| panes.set_active_session(""));
            live_checks::set_reduced_motion(true);
            true
        }),
    )];
    for id in crate::liquid_shader::theme_ids() {
        let out = out.clone();
        stages.push((
            "switch shader",
            Box::new(move |app, window, _| {
                if !window.global::<ChatLook>().get_reduced_motion() {
                    return false;
                }
                let prism = window.global::<LiquidPrism>();
                let before = prism.get_frame();
                app.engine.borrow_mut().set_reading_theme(id);
                crate::pump();
                check(
                    prism.get_enabled()
                        && prism.get_theme() == id
                        && prism.get_frame() != before
                        && prism.get_frame() != Image::default(),
                    id,
                );
                check(
                    window.global::<Palette>().get_light()
                        == matches!(id, "riso-halftone" | "compass-field" | "sunlit-muscat"),
                    "correct ink polarity",
                );
                true
            }),
        ));
        let mut frame = None;
        stages.push((
            "capture settled theme",
            Box::new(move |_, window, elapsed| {
                let prism = window.global::<LiquidPrism>();
                let still = frame.get_or_insert_with(|| prism.get_frame());
                if elapsed < Duration::from_millis(160) {
                    return false;
                }
                check(
                    *still == prism.get_frame(),
                    "reduced motion holds this frame",
                );
                shot(&out, &format!("{id}-desktop"));
                true
            }),
        ));
    }
    stages.push((
        "hide window with motion enabled",
        Box::new(|_, window, _| {
            live_checks::set_reduced_motion(false);
            window.global::<ChatLook>().set_window_shown(false);
            true
        }),
    ));
    let mut hidden = None;
    stages.push((
        "hidden window holds its frame",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let held = hidden.get_or_insert_with(|| prism.get_frame());
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(
                !window.global::<ChatLook>().get_reduced_motion() && *held == prism.get_frame(),
                "hidden backdrop pauses",
            );
            window.global::<ChatLook>().set_window_shown(true);
            true
        }),
    ));
    let mut visible = None;
    stages.push((
        "visible window resumes",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let start = visible.get_or_insert_with(|| prism.get_frame());
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(*start != prism.get_frame(), "visible backdrop advances");
            true
        }),
    ));
    stages.push((
        "return to flat",
        Box::new(|app, window, _| {
            app.engine
                .borrow_mut()
                .set_reading_theme("obsidian-frost-dark");
            crate::pump();
            let prism = window.global::<LiquidPrism>();
            check(
                !prism.get_enabled() && prism.get_frame() == Image::default(),
                "flat theme releases frame",
            );
            true
        }),
    ));
    run_stages(stages)
}

// Capture the private X display, since a snapshot on OpenGL can repaint
// through a raster canvas and bypass the effects being checked.
pub(super) fn native(out: String) {
    use super::{control, rows};
    use std::process::Command;
    if std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() != Ok("1") {
        check(false, "native glass requires the private X11 fixture");
        super::finish();
        return;
    }
    let baseline = std::env::var("CLARP_GLASS_BASELINE").as_deref() == Ok("1");
    let mut stages: Vec<Stage> = vec![(
        "open the native chat",
        Box::new(|app, window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            window
                .window()
                .set_size(slint::PhysicalSize::new(1440, 900));
            window
                .window()
                .set_position(slint::PhysicalPosition::new(0, 0));
            let turns = (0..16).map(|i| serde_json::json!({
                "id": format!("optics-{i}"),
                "role": if i%2 == 0 { "user" } else { "assistant" },
                "text": if i%2 == 0 { "What changes near the edge of a lens?" }
                    else { "The surface curves away from the viewer. Light bends through a steeper angle, and a narrow reflection traces the rim." }
            })).collect::<Vec<_>>();
            check(
                control(
                    "/__control/turns",
                    &serde_json::json!({"session":"rachel","turns":turns}),
                )
                .is_ok(),
                "seed conversation",
            );
            app.engine.borrow_mut().select("rachel");
            live_checks::set_reduced_motion(false);
            crate::pump();
            true
        }),
    )];
    for theme in [
        "orbital-rings",
        "cobalt-pool",
        "silk-aurora",
        "liquid-prism",
        "riso-halftone",
        "sunlit-muscat",
    ] {
        stages.push((
            "change glass",
            Box::new(move |app, window, _| {
                if !rows(window).iter().any(|r| r.id == "optics-15") {
                    return false;
                }
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                app.to_latest();
                crate::perf::take_frames();
                if baseline {
                    i_slint_renderer_skia::effects::set(window.window(), None);
                    let prism = window.global::<LiquidPrism>();
                    prism.set_gpu(false);
                    prism.invoke_settle();
                }
                true
            }),
        ));
        let out = out.clone();
        let path = out.clone();
        let mut drawn = 0;
        let mut ready = None;
        stages.push((
            "capture native glass",
            Box::new(move |_, window, elapsed| {
                let prism = window.global::<LiquidPrism>();
                if prism.get_theme() != theme || prism.get_gpu() == baseline {
                    return false;
                }
                let start = *ready.get_or_insert_with(|| {
                    crate::perf::take_frames();
                    elapsed
                });
                let summary = crate::perf::take_frames();
                drawn += summary.count;
                let interval = elapsed - start;
                if interval < Duration::from_millis(1500) || drawn < 5 {
                    return false;
                }
                println!("perf {theme} {drawn} redraws over {interval:?}");
                let display = std::env::var("DISPLAY").unwrap();
                let saved = Command::new("ffmpeg")
                    .args([
                        "-nostdin",
                        "-loglevel",
                        "error",
                        "-y",
                        "-f",
                        "x11grab",
                        "-video_size",
                        "1440x900",
                        "-i",
                        &display,
                        "-frames:v",
                        "1",
                        &format!("{path}/{theme}.png"),
                    ])
                    .status();
                check(saved.is_ok_and(|s| s.success()), theme);
                true
            }),
        ));
        if !baseline
            && matches!(theme, "cobalt-pool" | "liquid-prism")
            && std::env::var("CLARP_GLASS_VIDEO").as_deref() == Ok("1")
        {
            let mut recording: Option<std::process::Child> = None;
            stages.push((
                "record interaction",
                Box::new(move |_, _, elapsed| {
                    if let Some(process) = &mut recording {
                        let pos = 540 + (elapsed.as_millis() % 1000) * 3 / 5;
                        let _ = Command::new("xdotool")
                            .args(["mousemove", &pos.to_string(), "844"])
                            .status();
                        match process.try_wait() {
                            Ok(None) => return false,
                            Ok(Some(status)) => check(status.success(), "record private display"),
                            Err(_) => check(false, "wait for recorder"),
                        }
                        return true;
                    }
                    let display = std::env::var("DISPLAY").unwrap();
                    recording = Command::new("ffmpeg")
                        .args([
                            "-nostdin",
                            "-loglevel",
                            "error",
                            "-y",
                            "-f",
                            "x11grab",
                            "-framerate",
                            "60",
                            "-video_size",
                            "1440x900",
                            "-i",
                            &display,
                            "-frames:v",
                            "60",
                            "-vcodec",
                            "libx264",
                            "-preset",
                            "ultrafast",
                            "-pix_fmt",
                            "yuv420p",
                            &format!("{out}/{theme}.mp4"),
                        ])
                        .spawn()
                        .ok();
                    check(recording.is_some(), "start recorder");
                    let _ = Command::new("xdotool")
                        .args(["mousemove", "760", "450", "click", "--repeat", "4", "4"])
                        .status();
                    recording.is_none()
                }),
            ));
        }
    }
    super::run_with_timeout(stages, Duration::from_secs(60));
}
