//! Exercise direct animated-to-animated transitions while motion is off.
//! Each capture comes from the normal welcome screen against the fake Host.
use clarp_core::chat_key::Session;
use super::{Stage, check, live_checks, run_stages, shot};
use crate::{ChatLook, LiquidPrism, Palette};
use slint::{ComponentHandle, Image};
use std::time::Duration;

// A busy renderer can consume the whole observation period before the
// first timer callback. Measure from that sample, and require another draw.
#[derive(Default)]
struct Sample(Option<(Duration, u64, Image)>);

impl Sample {
    fn compare(&mut self, at: Duration, frame: u64, image: Image, wait_ms: u64) -> Option<bool> {
        let (start, draw, original) = self.0.get_or_insert_with(|| (at, frame, image.clone()));
        (frame > *draw && at.saturating_sub(*start) >= Duration::from_millis(wait_ms))
            .then(|| image != *original)
    }

    fn changed(&mut self, at: Duration, image: Image, wait_ms: u64) -> Option<bool> {
        self.compare(at, crate::headless::frames_drawn(), image, wait_ms)
    }
}

#[test]
fn delayed_first_sample_cannot_complete_an_observation() {
    let mut sample = Sample::default();
    let at = Duration::from_millis(450);
    assert_eq!(sample.compare(at, 1, Image::default(), 300), None);
    assert_eq!(
        sample.compare(at + Duration::from_millis(299), 2, Image::default(), 300),
        None
    );
    assert_eq!(sample.compare(at * 2, 1, Image::default(), 300), None);
    assert_eq!(
        sample.compare(at * 2, 2, Image::default(), 300),
        Some(false)
    );
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "open welcome",
        Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            app.engine
                .borrow_mut()
                .with_panes(|panes| panes.set_active_chat(clarp_core::panes::Content::Empty));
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
                        == matches!(
                            id,
                            "riso-halftone" | "compass-field" | "sunlit-muscat" | "arctic-glass"
                                | "rose-thread-light" | "storm-smoke-light" | "dune-grain-light"
                        ),
                    "correct ink polarity",
                );
                true
            }),
        ));
        let mut frame = Sample::default();
        stages.push((
            "capture settled theme",
            Box::new(move |_, window, elapsed| {
                let prism = window.global::<LiquidPrism>();
                let Some(moved) = frame.changed(elapsed, prism.get_frame(), 160) else {
                    return false;
                };
                check(!moved, "reduced motion holds this frame");
                shot(&out, &format!("{id}-desktop"));
                true
            }),
        ));
    }
    stages.push((
        "hide window with motion enabled",
        Box::new(|_, window, _| {
            live_checks::set_reduced_motion(false);
            crate::platform::desktop::set_shown(window, false);
            true
        }),
    ));
    let mut hidden = Sample::default();
    stages.push((
        "hidden window holds its frame",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let Some(moved) = hidden.changed(elapsed, prism.get_frame(), 300) else {
                return false;
            };
            check(
                !window.global::<ChatLook>().get_reduced_motion() && !moved,
                "hidden backdrop pauses",
            );
            crate::platform::desktop::set_shown(window, true);
            true
        }),
    ));
    let mut visible = Sample::default();
    stages.push((
        "visible window resumes",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let Some(moved) = visible.changed(elapsed, prism.get_frame(), 300) else {
                return false;
            };
            if !moved {
                return false;
            }
            check(window.get_prism_running(), "visible backdrop advances");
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
    if std::env::var_os("CLARP_CHECK_VOICE_STAGES").is_some() { return voice_stages::run(out); }
    use super::{control, rows};
    use std::process::Command;
    let wayland = std::env::var("CLARP_TEST_PRIVATE_WAYLAND").as_deref() == Ok("1")
        && std::env::var_os("WAYLAND_DISPLAY").is_some();
    if !wayland
        && (std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() != Ok("1")
            || std::env::var_os("DISPLAY").is_none())
    {
        check(false, "native glass requires a private display fixture");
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
            let conversation = [
                "What makes the edge of a lens so bright?",
                "At shallow angles, more of the light reflects back. Move the lamp to the left and watch the highlight follow the curve.",
                "And the colours along the rim?",
                "Each wavelength bends by a slightly different amount. The split is strongest where the surface turns away from you.",
                "Can we keep the centre quiet?",
                "Yes. A frosted interior softens the moving scene. A narrow polished edge keeps the shape of a passing line visible.",
                "Let’s compare the paper and dark palettes.",
                "Start with Cobalt Pool for the bright caustics, then switch to Sunlit Muscat. The palm shadows make subtle changes easy to spot.",
                "How do the rings help?",
                "A continuous arc gives the eye a reference. Follow one line across the rail, a message and the composer.",
                "Does the text move as well?",
                "Only the scene behind the glass moves. The label is drawn afterwards, so every letter keeps its shape.",
                "What should I look for while scrolling?",
                "Watch a line of text approach the header. It should bend at the lower edge, then dissolve into the frosted centre.",
                "Try the sidebar next.",
                "The filter highlight follows the selected tab. The control compresses when pressed and settles as you release it.",
            ];
            let turns = conversation
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    serde_json::json!({
                        "id": format!("optics-{i}"),
                        "role": if i%2 == 0 { "user" } else { "assistant" },
                        "text": text
                    })
                })
                .collect::<Vec<_>>();
            check(
                control(
                    "/__control/turns",
                    &serde_json::json!({"session":"rachel","turns":turns}),
                )
                .is_ok(),
                "seed conversation",
            );
            app.engine.borrow_mut().select(&Session::new("rachel"));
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
                super::quiet(true);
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
        let mut ready = None;
        let mut sampling = None;
        stages.push((
            "capture native glass",
            Box::new(move |_, window, elapsed| {
                let prism = window.global::<LiquidPrism>();
                if prism.get_theme() != theme || prism.get_gpu() == baseline {
                    return false;
                }
                let start = *ready.get_or_insert(elapsed);
                if elapsed - start < Duration::from_millis(1200) {
                    return false;
                }
                let begin = *sampling.get_or_insert_with(|| {
                    crate::perf::probe_redraws(true);
                    elapsed
                });
                if elapsed - begin < Duration::from_secs(3) {
                    return false;
                }
                let samples = crate::perf::probe_redraws(false);
                super::quiet(false);
                let count = samples.len();
                check(count >= 2, "autonomous native redraws");
                let timings: Vec<_> = samples
                    .windows(2)
                    .map(|pair| {
                        [
                            crate::perf::ms(pair[1].0.duration_since(pair[0].0)),
                            crate::perf::ms(pair[1].1),
                        ]
                    })
                    .collect();
                let timing_path = format!("{path}/{theme}.json");
                check(std::fs::write(timing_path, serde_json::json!({
                    "theme": theme, "seconds": (elapsed-begin).as_secs_f64(), "redraws": count,
                    "interval_and_redraw_ms": timings
                }).to_string()).is_ok(), "save raw frame times");
                println!("perf {theme} {count} redraws over {:?}", elapsed - begin);
                if wayland {
                    // Wayland has no X root window. Read the wgpu-backed
                    // render target only after stopping the timing probe.
                    let result = window
                        .window()
                        .take_snapshot()
                        .map_err(|e| e.to_string())
                        .and_then(|frame| {
                            image::save_buffer(
                                format!("{path}/{theme}.png"),
                                frame.as_bytes(),
                                frame.width(),
                                frame.height(),
                                image::ColorType::Rgba8,
                            )
                            .map_err(|e| e.to_string())
                        });
                    check(result.is_ok(), &format!("{theme} snapshot {result:?}"));
                    return true;
                }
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
        if !wayland
            && !baseline
            && theme == "cobalt-pool"
            && std::env::var("CLARP_GLASS_VIDEO").as_deref() == Ok("1")
        {
            let mut recording = None;
            stages.push((
                "record interaction",
                Box::new(move |app, _, elapsed| {
                    if recording.is_none() {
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
                                "300",
                                "-vcodec",
                                "libx264",
                                "-preset",
                                "ultrafast",
                                "-crf",
                                "16",
                                "-pix_fmt",
                                "yuv420p",
                                &format!("{out}/interaction.mp4"),
                            ])
                            .spawn()
                            .ok();
                        check(recording.is_some(), "start recorder");
                        check(
                            std::fs::write(format!("{out}/recording"), b"ready").is_ok(),
                            "signal input driver",
                        );
                        return recording.is_none();
                    }
                    let next = if elapsed >= Duration::from_millis(4200) {
                        "liquid-prism"
                    } else if elapsed >= Duration::from_millis(3400) {
                        "silk-aurora"
                    } else {
                        "cobalt-pool"
                    };
                    if app.engine.borrow().reading_theme() != next {
                        app.engine.borrow_mut().set_reading_theme(next);
                        crate::pump();
                    }
                    match recording.as_mut().unwrap().try_wait() {
                        Ok(None) => return false,
                        Ok(Some(status)) => check(status.success(), "record private display"),
                        Err(_) => check(false, "wait for recorder"),
                    }
                    true
                }),
            ));
        }
    }
    super::run_with_timeout(stages, Duration::from_secs(60));
}

#[path = "voice_stages.rs"]
mod voice_stages;
