//! Time the mounted fullscreen Track, including pointer delivery, queued
//! decoder commands and the pictures left in the software window. Only the
//! synthetic clip in tests/check.sh has this machine-readable time strip.

use std::cell::RefCell;
use std::ffi::CStr;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

use super::playback_checks::{bridge, video};
use super::{Rect, Stage, check, labelled, quiet, requests, run_stages, shot};
use crate::perf::{self, ms};
use crate::{AppWindow, headless, platform, playback};

const HZ: usize = 120;
const ORIGIN: u32 = 5440;
const LOW: u32 = 1200;
const HIGH: u32 = 10400;
const GOP_MS: u32 = 2000;

// FFmpeg independently checks all 300 frame numbers against their PTS.
// An unreadable or torn pair must never turn into a guessed time.
fn decode(mut edge: impl FnMut(u32, bool) -> bool) -> Option<u32> {
    let mut frame = 0;
    for bit in 0..9 {
        let high = edge(bit, true);
        if high == edge(bit, false) {
            return None;
        }
        frame |= u32::from(high) << bit;
    }
    (frame < 300).then_some(frame * 40)
}

fn visible_ms((x, y, w, h): Rect) -> Option<u32> {
    // Both mpv and the Slint image center and contain the 320x240 source.
    // The headless contrast probe insets its box by 16/24 and 8/8 px.
    let unit = (w / 320.0).min(h / 240.0);
    decode(|bit, top| {
        let left = x + w / 2.0 + (28.0 * bit as f32 - 112.0) * unit;
        let row = y + h / 2.0 + (if top { -12.0 } else { 12.0 }) * unit;
        let patch = (left - 5.0 * unit - 16.0, row - 9.0, 10.0 * unit + 40.0, 18.0);
        headless::has_text_contrast(patch, 1.0)
    })
}

fn gets() -> usize {
    requests("GET", "/media/playback-video").len()
}

fn millis(seconds: f64) -> u32 {
    (seconds * 1000.0).round() as u32
}

struct Trace {
    start: Instant,
    cpu: Duration,
    gets: usize,
    first_frame: usize,
    origin: u32,
    // Times relative to the start of this trial (ms), media times also ms.
    inputs: Vec<(f64, u32, bool)>,
    dispatch: Vec<(f64, f64, f64)>,
    commands: Vec<(f64, u64, u32, String)>,
    paints: Vec<(f64, Option<u32>)>,
    positions: Vec<u32>,
    checkpoints: Vec<Option<u32>>,
    end: Option<(f64, u32, bool)>,
    active_cpu: Option<f64>,
    bridge_cancel: bool,
}

thread_local! {
    static ACTIVE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

fn record(write: impl FnOnce(&mut Trace, f64)) {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(t) = slot {
            let at = ms(t.start.elapsed());
            write(t, at);
        }
    });
}

// Called synchronously from the admitted gesture and the actual async
// command queue. None of these callbacks declares a picture visible.
pub(crate) fn input(seconds: f64, down: bool) {
    record(|t, at| t.inputs.push((at, millis(seconds), down)));
}

pub(crate) fn finish(seconds: f64, cancel: bool) {
    record(|t, at| {
        t.end = Some((at, millis(seconds), cancel));
        t.active_cpu = Some(ms(perf::thread_cpu().saturating_sub(t.cpu)));
    });
}

pub(crate) fn seek(ticket: u64, target: &CStr, mode: &CStr) {
    record(|t, at| {
        let seconds = target.to_str().unwrap().parse().unwrap();
        t.commands.push((at, ticket, millis(seconds), mode.to_string_lossy().into_owned()));
    });
}

fn begin(surface: Rect, origin: u32) -> Instant {
    let before = gets();
    let start = Instant::now();
    ACTIVE.with_borrow_mut(|slot| {
        *slot = Some(Trace {
            start,
            cpu: perf::thread_cpu(),
            gets: before,
            first_frame: headless::frames_drawn() as usize,
            origin,
            inputs: Vec::with_capacity(HZ + 1),
            dispatch: Vec::with_capacity(HZ),
            commands: Vec::with_capacity(64),
            paints: Vec::new(),
            positions: Vec::new(),
            checkpoints: Vec::new(),
            end: None,
            active_cpu: None,
            bridge_cancel: false,
        });
    });
    let key = video().key;
    headless::after_draw(Some(Box::new(move || {
        record(|t, at| {
            t.paints.push((at, visible_ms(surface)));
            let window = crate::window().expect("mounted player");
            t.positions.push(millis(f64::from(bridge(&window).get_position())));
            t.checkpoints.push(playback::saved_position(&key).map(millis));
        });
    })));
    start
}

#[derive(Clone, Copy)]
struct Gesture {
    name: &'static str,
    from: u32,
    to: u32,
    cancel: bool,
    hold: bool,
}

impl Gesture {
    fn expected(self) -> u32 {
        if self.cancel { ORIGIN } else { self.to }
    }

    fn position(self, track: Rect, fraction: f32) -> LogicalPosition {
        let (x, y, w, h) = track;
        let at = self.from as f32 + (self.to as f32 - self.from as f32) * fraction;
        LogicalPosition::new(x + w * (at / 12000.0), y + h / 2.0)
    }

    fn end(self, window: &AppWindow, track: Rect) {
        if self.cancel {
            window.window().dispatch_event(WindowEvent::PointerExited);
            // A backend may retain pointer capture on exit. Exercise the
            // bridge's explicit cancel in that case and label the path.
            if ACTIVE.with_borrow(|s| s.as_ref().is_some_and(|t| t.end.is_none())) {
                record(|t, _| t.bridge_cancel = true);
                bridge(window).invoke_finish_seek(self.to as f32 / 1000.0, true);
            }
        }
        // Also clear a retained pointer grab after an explicit cancellation.
        window.window().dispatch_event(WindowEvent::PointerReleased {
            position: self.position(track, 1.0),
            button: PointerEventButton::Left,
        });
    }

    fn drive(self, window: &AppWindow, surface: Rect, track: Rect) {
        let position = self.position(track, 0.0);
        window.window().dispatch_event(WindowEvent::PointerMoved { position });
        let start = begin(surface, ORIGIN);
        window.window().dispatch_event(WindowEvent::PointerPressed {
            position, button: PointerEventButton::Left,
        });
        if self.hold {
            // Two more positions in the same event turn, across several
            // GOPs. No more input to rescue a dropped final preview.
            for fraction in [0.5, 1.0] {
                window.window().dispatch_event(WindowEvent::PointerMoved {
                    position: self.position(track, fraction),
                });
            }
            slint::Timer::single_shot(Duration::from_millis(350), move || {
                if let Some(window) = crate::window() {
                    self.end(&window, track);
                }
            });
            return;
        }
        // Use absolute wall-clock deadlines independent of UI or paint
        // speed. Record actual send, queue and dispatch times even on a
        // slow runner. No staged timer or frame hook produces input.
        platform::runtime::handle().spawn_blocking(move || {
            for i in 1..=HZ {
                let due = Duration::from_secs_f64(i as f64 / HZ as f64);
                std::thread::sleep(due.saturating_sub(start.elapsed()));
                let sent = Instant::now();
                if slint::invoke_from_event_loop(move || {
                    let Some(window) = crate::window() else { return };
                    let before = Instant::now();
                    window.window().dispatch_event(WindowEvent::PointerMoved {
                        position: self.position(track, i as f32 / HZ as f32),
                    });
                    let took = ms(before.elapsed());
                    record(|t, _| t.dispatch.push((ms(sent - start), ms(before - sent), took)));
                    if i == HZ {
                        self.end(&window, track);
                    }
                }).is_err() {
                    break;
                }
            }
        });
    }
}

// Only count a different picture. Ignore thumb repaints and unknown PTS.
// Include the initial and terminal stalls in the longest visible gap.
fn changes(origin: u32, paints: &[(f64, Option<u32>)], end: f64) -> (Vec<(f64, u32)>, f64) {
    let mut previous = origin;
    let mut moves = Vec::new();
    let mut last = 0.0;
    let mut gap = 0.0_f64;
    for &(at, pts) in paints {
        if let Some(pts) = pts && pts != previous {
            moves.push((at, pts));
            previous = pts;
            gap = gap.max(at - last);
            last = at;
        }
    }
    (moves, gap.max(end - last))
}

fn report(gesture: Option<Gesture>) {
    headless::after_draw(None);
    let t = ACTIVE.with_borrow_mut(Option::take).expect("active timing trial");
    let elapsed = ms(t.start.elapsed());
    let cpu = ms(perf::thread_cpu().saturating_sub(t.cpu));
    let end = t.end.map_or(elapsed, |e| e.0);
    let split = t.paints.partition_point(|&(at, _)| at < end);
    let (active, after) = t.paints.split_at(split);
    let (moves, longest) = changes(t.origin, active, end);
    let stats = perf::stats();
    let paint_ms: Vec<_> = stats.frames[t.first_frame..].iter().take(split).map(|f| ms(f.took)).collect();
    let errors: Vec<_> = active.iter().filter_map(|&(at, pts)| {
        let &(_, target, _) = t.inputs.iter().rev().find(|input| input.0 <= at)?;
        Some(pts?.abs_diff(target))
    }).collect();
    let gets_after = gets();
    let previews = t.commands.iter().filter(|c| c.3 == "absolute+keyframes").count();
    let expected = gesture.map(Gesture::expected);
    let exact = after.iter().position(|&(_, pts)| pts.is_some() && pts == expected);
    let held = active.last().and_then(|&(_, pts)| pts);
    let final_preview = t.commands.iter().rev().find(|c| c.3 == "absolute+keyframes");
    let last_input = t.inputs.last().copied();
    let held_delay = last_input.and_then(|(at, target, _)| {
        active.iter().find(|(shown, pts)| {
            *shown >= at && pts.is_some_and(|p| p.abs_diff(target) < GOP_MS)
        }).map(|p| p.0 - at)
    });
    let motion_hz = t.inputs.first().zip(last_input).and_then(|(first, last)| {
        (!t.dispatch.is_empty() && last.0 > first.0)
            .then(|| (t.inputs.len() - 1) as f64 * 1000.0 / (last.0 - first.0))
    });
    let case = gesture.map_or("playback", |g| g.name);
    let trace = json!({
        "inputs": t.inputs, "dispatch": t.dispatch, "commands": t.commands,
        "paints": t.paints, "draw_ms": paint_ms, "changes": moves, "error_ms": errors,
        "checkpoint_ms": t.checkpoints, "position_ms": t.positions,
    });
    println!("perf scrub_timing {}", json!({
        "case": case, "display_hz": 60, "origin_ms": t.origin, "window_ms": elapsed,
        "checkpoint_final_ms": playback::saved_position(&video().key).map(millis),
        "active_cpu_ms": t.active_cpu.unwrap_or(cpu), "active_ms": end,
        "motions": t.inputs.len().saturating_sub(1), "motion_hz": motion_hz,
        "preview_count": previews, "exact_count": t.commands.len() - previews,
        "last_preview_target_ms": final_preview.map(|c| c.2), "held_within_gop_ms": held_delay,
        "finish": t.end, "bridge_cancel": t.bridge_cancel, "expected_ms": expected,
        "active_paints": split, "paint_count": t.paints.len(),
        "unreadable": active.iter().filter(|p| p.1.is_none()).count(),
        "change_count": moves.len(), "last_active_pts_ms": held,
        "longest_gap_ms": longest, "trace": trace,
        "release_to_picture_ms": exact.map(|i| after[i].0 - end),
        "gets_before": t.gets, "gets_after": gets_after
    }));
    check(t.gets == 1 && gets_after == 1, "one initial media GET and no further GETs");
    check(!moves.is_empty(), "different time-coded pictures reached the window");
    let Some(g) = gesture else {
        check(moves.last().is_some_and(|m| m.1 >= HIGH), "playback covered the drag interval");
        return;
    };
    check(t.positions[..split].iter().all(|&p| p == ORIGIN)
        && t.positions[split..].iter().all(|&p| p.abs_diff(g.expected()) < 40),
        "preview pictures leave the playhead at origin until the final action");
    check(t.checkpoints[..split].iter().all(|v| v.is_some_and(|p| p.abs_diff(ORIGIN) < 40))
        && playback::saved_position(&video().key).is_some_and(|p| millis(p).abs_diff(g.expected()) < 40),
        "the checkpoint stayed at origin during previews and settled at the exact action");
    let count = if g.hold { 2 } else { HZ };
    check(t.inputs.len() == count + 1
        && t.inputs.first().is_some_and(|i| i.2 && i.1 == g.from)
        && t.inputs.last().is_some_and(|i| i.1 == g.to)
        && t.inputs.windows(2).all(|w| !w[1].2 && if g.to > g.from {
            w[1].1 > w[0].1
        } else {
            w[1].1 < w[0].1
        }), "Track admitted the press and every motion in order");
    if g.hold {
        check(
            t.inputs.first().zip(last_input)
                .is_some_and(|(first, last)| last.0 - first.0 < 1000.0 / 60.0),
            "the held burst fit in one preview interval",
        );
        check(
            previews == 2 && t.commands[0].2 == g.from && final_preview.is_some_and(|c| c.2 == g.to),
            "one leading preview and one for the last held motion",
        );
        check(
            held_delay.is_some()
                && held.is_some_and(|pts| pts.is_multiple_of(GOP_MS) && pts.abs_diff(g.to) < GOP_MS),
            "a keyframe within one GOP of the held target reached the screen before release",
        );
    } else {
        check(t.dispatch.len() == HZ && end >= 999.0, "120 wall-clock motions over one second");
        check(moves.windows(2).any(|w| if g.to > g.from {
            w[1].1 > w[0].1
        } else {
            w[1].1 < w[0].1
        }), "visible changes follow the sweep direction");
    }
    check(t.end.is_some_and(|(_, target, cancel)| target == g.to && cancel == g.cancel),
        "the gesture ended with the requested action");
    check(previews > 0 && previews + 1 == t.commands.len()
        && t.commands[..previews].iter().all(|c| c.0 <= end && c.1 == 0 && c.3 == "absolute+keyframes")
        && t.commands.last().is_some_and(|c| c.0 >= end && c.1 > 0 && c.2 == g.expected() && c.3 == "absolute+exact"),
        "keyframe previews then exactly one final exact seek");
    check(exact.is_some_and(|i| after[i..].iter().all(|p| p.1 == expected)),
        "the painted final picture is exact and stays exact");
}

fn trial(stages: &mut Vec<Stage>, g: Gesture, out: &str) {
    stages.push(("position before drag", Box::new(|_, window, _| {
        let b = bridge(window);
        if b.get_playing() || !playback::seek_settled() {
            return false;
        }
        b.invoke_seek_to(ORIGIN as f32 / 1000.0);
        true
    })));
    stages.push(("press mounted timeline", Box::new(move |_, window, elapsed| {
        let (Some(surface), Some(track)) = (labelled("Synthetic clip"), labelled("Position")) else {
            return false;
        };
        let b = bridge(window);
        if elapsed < Duration::from_millis(250) || !playback::seek_settled()
            || visible_ms(surface) != Some(ORIGIN) || b.get_playing()
            || millis(f64::from(b.get_position())) != ORIGIN {
            return false;
        }
        // Account for any sub-frame duration rounding in the demuxer.
        let (x, y, width, height) = track;
        g.drive(window, surface, (x, y, width * 12.0 / b.get_duration(), height));
        true
    })));
    let dir = out.to_owned();
    stages.push(("final exact picture", Box::new(move |_, window, elapsed| {
        let ended = ACTIVE.with_borrow(|s| s.as_ref().is_some_and(|t| {
            t.end.is_some_and(|end| ms(t.start.elapsed()) - end.0 >= 350.0)
        }));
        let b = bridge(window);
        let ready = ended && playback::seek_settled() && !b.get_playing()
            && b.get_message().is_empty() && millis(f64::from(b.get_position())).abs_diff(g.expected()) < 40
            && labelled("Synthetic clip").and_then(visible_ms) == Some(g.expected());
        if !ready && elapsed < Duration::from_secs(5) {
            return false;
        }
        report(Some(g));
        check(ready, &format!("{} settled paused at {} ms", g.name, g.expected()));
        shot(&dir, g.name);
        true
    })));
}

pub(super) fn run(out: String) {
    if !std::env::var("CLARP_BASE_URL").is_ok_and(|url| super::url_host(&url).is_some())
        || std::env::var_os("CLARP_TEST_VIDEO").is_none()
    {
        check(false, "scrub-timings needs the private check.sh fixture");
        super::finish();
        return;
    }
    let mut stages: Vec<Stage> = vec![
        ("open scrub fixture", Box::new(|app, window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            quiet(true);
            headless::pace(headless::Pacing { partial: true, hz: 60 });
            playback::open(app, video());
            bridge(window).invoke_toggle_fullscreen();
            true
        })),
        ("paint first barcode", Box::new(|_, window, elapsed| {
            let Some(surface) = labelled("Synthetic clip") else { return false };
            if elapsed < Duration::from_millis(500) || visible_ms(surface) != Some(0)
                || !playback::seek_settled() || labelled("Position").is_none() {
                return false;
            }
            let b = bridge(window);
            check(b.get_fullscreen() && !b.get_playing(), "the paused clip and controls fill the window");
            // The muxed video has 300 frames at 25 Hz. Some decoders also
            // count the 1,024-sample AAC priming packet in the track length.
            // Keep the picture checks on the original video timestamps.
            let duration = b.get_duration();
            let primed = 12.0 + 1024.0 / 48_000.0;
            check((duration - 12.0).abs() < 0.001 || (duration - primed).abs() < 0.001,
                &format!("12 s video with at most one AAC priming packet ({duration} s)"));
            begin(surface, 0);
            b.invoke_toggle();
            true
        })),
        ("watch at normal speed", Box::new(|_, window, elapsed| {
            let b = bridge(window);
            if b.get_position() < 10.8 && elapsed < Duration::from_secs(13) {
                return false;
            }
            report(None);
            check(b.get_playing() && playback::observed_rate() == Some(1.0),
                "playback at normal speed before scrubbing");
            b.invoke_toggle();
            true
        })),
    ];
    for (name, from, to, cancel, hold) in [
        ("forward_release", LOW, HIGH, false, false),
        ("reverse_release", HIGH, LOW, false, false),
        ("forward_cancel", LOW, HIGH, true, false),
        ("reverse_cancel", HIGH, LOW, true, false),
        ("forward_hold", LOW, HIGH, false, true),
        ("reverse_hold", HIGH, LOW, true, true),
    ] {
        trial(&mut stages, Gesture { name, from, to, cancel, hold }, &out);
    }
    // Separate untimed transport checks. A toggle while dragging changes
    // what happens on release, never playback during the drag.
    stages.push(("request resume during paused drag", Box::new(|_, window, _| {
        let b = bridge(window);
        b.invoke_preview_seek(1.2, true);
        b.invoke_preview_seek(5.44, false);
        b.invoke_toggle();
        true
    })));
    stages.push(("release to play", Box::new(|_, window, elapsed| {
        if elapsed < Duration::from_millis(250) {
            return false;
        }
        let b = bridge(window);
        check(!b.get_playing(), "play during a drag waits for release");
        b.invoke_finish_seek(5.44, false);
        true
    })));
    stages.push(("toggle off and release immediately", Box::new(|_, window, _| {
        let b = bridge(window);
        if !playback::seek_settled() || !b.get_playing()
            || labelled("Synthetic clip").and_then(visible_ms).is_none_or(|p| p <= ORIGIN + 400) {
            return false;
        }
        b.invoke_preview_seek(10.4, true);
        b.invoke_preview_seek(1.2, false);
        b.invoke_toggle();
        b.invoke_finish_seek(1.2, false);
        true
    })));
    stages.push(("close player", Box::new(|_, window, elapsed| {
        if elapsed < Duration::from_millis(500) {
            return false;
        }
        check(!bridge(window).get_playing() && playback::seek_settled()
            && labelled("Synthetic clip").and_then(visible_ms) == Some(LOW),
            "pause during a playing drag keeps the released picture paused");
        check(gets() == 1, "all gestures used one cached clip");
        playback::close();
        headless::pace(headless::Pacing::default());
        quiet(false);
        true
    })));
    run_stages(stages);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complementary_barcodes_inside_the_clip_have_a_time() {
        for frame in 0_u32..512 {
            let read = decode(|bit, top| (frame & (1 << bit) != 0) == top);
            assert_eq!(read, (frame < 300).then_some(frame * 40));
        }
        assert_eq!(decode(|_, _| false), None);
        assert_eq!(decode(|bit, top| top || bit == 5), None);
    }

    #[test]
    fn same_picture_and_unknown_paints_do_not_shorten_a_stall() {
        let paints = [(4.0, Some(4000)), (9.0, None), (25.0, Some(2000)),
            (30.0, Some(2000)), (55.0, Some(0))];
        assert_eq!(changes(4000, &paints, 100.0), (vec![(25.0, 2000), (55.0, 0)], 45.0));
        assert_eq!(changes(4000, &paints[..2], 100.0), (Vec::new(), 100.0));
    }
}
