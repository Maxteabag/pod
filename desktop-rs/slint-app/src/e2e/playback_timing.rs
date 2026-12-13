//! Playback timing uses the real decoder and the window's frame handoff. The
//! stage timer only schedules actions, it never supplies a latency sample.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use super::playback_checks::{bridge, colourful, picture, video};
use super::{Stage, check, requests, run_stages};
use crate::playback;

struct Probe {
    started_unix_s: f64,
    dispatch_ms: Option<f64>,
    name: &'static str,
    start: Instant,
    previous: u64,
    frames: Vec<f64>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

fn begin(name: &'static str, previous: u64) {
    ACTIVE.with(|slot| {
        *slot.borrow_mut() = Some(Probe {
            name,
            started_unix_s: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64(),
            dispatch_ms: None,
            start: Instant::now(),
            previous,
            frames: Vec::new(),
        })
    });
}

/// Called synchronously after the bridge accepts the current player's picture.
pub(crate) fn frame(window: &crate::AppWindow) {
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(probe) = slot.as_mut() else { return };
        let at = probe.start.elapsed().as_secs_f64() * 1000.0;
        let now = picture(window);
        if now != 0 && probe.previous != now {
            probe.frames.push(at);
            probe.previous = now;
        }
    });
}

fn finish_sample() {
    let Some(sample) = ACTIVE.with(|slot| slot.borrow_mut().take()) else {
        check(false, "no active playback probe");
        return;
    };
    check(!sample.frames.is_empty(), sample.name);
    println!(
        "perf playback {}",
        serde_json::json!({
            "case": sample.name, "started_unix_s": sample.started_unix_s, "dispatch_ms": sample.dispatch_ms,
            "frames_ms": sample.frames,
            "window_ms": sample.start.elapsed().as_secs_f64() * 1000.0,
            "requests": requests("GET", "/media/playback-video").len()
        })
    );
}

fn ready() -> bool {
    ACTIVE.with(|slot| slot.borrow().as_ref().is_some_and(|p| !p.frames.is_empty()))
}

pub(super) fn run() {
    let mut stages: Vec<Stage> = Vec::new();
    for label in ["cold_open", "warm_open", "warm_open"] {
        stages.push((
            "open",
            Box::new(move |app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                begin(label, 0);
                playback::open(app, video());
                let returned = Instant::now();
                ACTIVE.with_borrow_mut(|slot| {
                    let sample = slot.as_mut().unwrap();
                    sample.dispatch_ms = Some(crate::perf::ms(returned - sample.start));
                });
                true
            }),
        ));
        stages.push((
            "first decoded frame",
            Box::new(move |_, window, elapsed| {
                if !ready()
                    || bridge(window).get_preparing()
                    || elapsed < Duration::from_millis(350)
                {
                    return false;
                }
                check(
                    colourful(window) && !bridge(window).get_playing(),
                    "clip opens paused on a real frame",
                );
                finish_sample();
                if label == "cold_open" {
                    playback::close();
                }
                true
            }),
        ));
    }
    for target in [
        6.24_f32, 2.12, 8.48, 1.72, 7.44, 3.08, 9.04, 1.12, 5.60, 2.36, 8.72, 1.0,
    ] {
        stages.push((
            "seek",
            Box::new(move |_, window, _| {
                let b = bridge(window);
                begin(
                    if b.get_position() < target {
                        "forward"
                    } else {
                        "backward"
                    },
                    picture(window),
                );
                let start = Instant::now();
                b.invoke_seek_to(target);
                println!(
                    "perf seek_dispatch_ms {:.6}",
                    start.elapsed().as_secs_f64() * 1000.0
                );
                true
            }),
        ));
        stages.push((
            "settled seek",
            Box::new(move |_, window, elapsed| {
                if !ready() || !playback::seek_settled() || elapsed < Duration::from_millis(300) {
                    return false;
                }
                let b = bridge(window);
                check(
                    b.get_message().is_empty() && !b.get_playing(),
                    "no error or unintended playback",
                );
                check(
                    (b.get_position() - target).abs() < 0.12,
                    &format!("seek at {} targets {target}", b.get_position()),
                );
                finish_sample();
                true
            }),
        ));
    }
    for expected in [1.25_f32, 1.5, 2.0, 1.0] {
        stages.push((
            "set speed",
            Box::new(move |_, window, _| {
                check(
                    bridge(window).invoke_key("s".into(), false),
                    "S changes playback speed",
                );
                true
            }),
        ));
        stages.push((
            "speed acknowledged",
            Box::new(move |_, window, _| {
                let b = bridge(window);
                if playback::observed_rate() != Some(f64::from(expected)) {
                    return false;
                }
                check(
                    b.get_rate() == expected && !b.get_playing(),
                    "decoder and paused speed button agree",
                );
                true
            }),
        ));
    }
    stages.push((
        "start playback",
        Box::new(|_, window, _| {
            begin("playback", picture(window));
            bridge(window).invoke_toggle();
            true
        }),
    ));
    stages.push((
        "moving frames",
        Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_secs(3) {
                return false;
            }
            let b = bridge(window);
            check(
                b.get_playing() && b.get_position() > 2.0,
                "playback progresses",
            );
            finish_sample();
            b.invoke_toggle();
            true
        }),
    ));
    stages.push((
        "scrub",
        Box::new(|_, window, elapsed| {
            if bridge(window).get_playing() || elapsed < Duration::from_millis(300) {
                return false;
            }
            let b = bridge(window);
            let start = Instant::now();
            let mut timings = Vec::new();
            for n in 0..120 {
                let dispatch = Instant::now();
                b.invoke_preview_seek(1.2 + n as f32 * 0.075, n == 0);
                timings.push(dispatch.elapsed().as_secs_f64() * 1000.0);
            }
            b.invoke_finish_seek(3.2, false);
            println!(
                "perf scrub {}",
                serde_json::json!({
                    "elapsed_ms": start.elapsed().as_secs_f64() * 1000.0, "dispatch_ms": timings
                })
            );
            true
        }),
    ));
    stages.push((
        "finish",
        Box::new(|_, window, elapsed| {
            let b = bridge(window);
            if !playback::seek_settled()
                || elapsed < Duration::from_millis(700)
                || (b.get_position() - 3.2).abs() >= 0.12
            {
                return false;
            }
            check(
                b.get_message().is_empty() && !b.get_playing(),
                "scrub settles paused at the chosen time",
            );
            playback::close();
            true
        }),
    ));
    for cancelled in [true, false] {
        stages.push((
            "reopen for scrub and close",
            Box::new(move |app, window, _| {
                playback::open(app, video());
                if !cancelled {
                    // Both inputs precede the first UI callback from this decoder.
                    let b = bridge(window);
                    check((b.get_position() - 3.2).abs() < 0.15, "reopen at cancelled origin");
                    b.invoke_seek_to(4.4);
                    b.invoke_preview_seek(10.7, true);
                }
                true
            }),
        ));
        if !cancelled {
            stages.push((
                "cancel press after paused load without a preview",
                Box::new(|_, window, elapsed| {
                    let b = bridge(window);
                    if b.get_preparing() || !b.get_has_frame() || elapsed < Duration::from_millis(450) {
                        return false;
                    }
                    b.invoke_finish_seek(10.7, true);
                    true
                }),
            ));
        }
        stages.push((
            "preview",
            Box::new(move |_, window, elapsed| {
                let b = bridge(window);
                if !playback::seek_settled()
                    || elapsed < Duration::from_millis(450)
                    || !b.get_has_frame()
                    || (b.get_position() - if cancelled { 3.2 } else { 4.4 }).abs() > 0.15
                {
                    return false;
                }
                check(!b.get_playing() && b.get_message().is_empty(), "paused selection survived reopen");
                b.invoke_preview_seek(10.7, true);
                true
            }),
        ));
        stages.push((
            "close before seek completion",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                let b = bridge(window);
                b.invoke_finish_seek(6.25, cancelled);
                playback::close();
                let saved = playback::saved_position(&video().key).unwrap_or_default();
                let expected = if cancelled { 3.2 } else { 6.25 };
                check(
                    (saved - expected).abs() < 0.15,
                    &format!("close after scrub stores {expected}, observed {saved}"),
                );
                true
            }),
        ));
    }
    run_stages(stages);
}
