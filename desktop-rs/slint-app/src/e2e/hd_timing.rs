//! hd-timings: one certified six-second clip per fresh process. Only the
//! mounted software window supplies picture times. The stage timer drives
//! actions, checks settlement and bounds failures.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::playback_checks::{bridge, video};
use super::{Rect, Stage, check, labelled, quiet, requests, run_stages, shot};
use crate::perf::{ms, thread_cpu};
use crate::{AppWindow, headless, platform::mpv::CHUNK, playback};

const PATH: &str = "/media/playback-video";
const HOLD_MS: f64 = 300.0;
const TENTHS: [u32; 16] = [7, 27, 47, 27, 7, 39, 53, 39, 13, 21, 47, 21, 13, 53, 39, 7];

#[derive(Clone, Copy)]
struct Clip {
    fps: u32,
    gop: u32,
    bytes: u64,
}

impl Clip {
    fn load() -> Result<Self, String> {
        let path = PathBuf::from(std::env::var_os("CLARP_TEST_VIDEO").ok_or("missing staged clip")?);
        let receipt = std::fs::read(path.with_extension("mp4.json")).map_err(|e| e.to_string())?;
        let meta: Value = serde_json::from_slice(&receipt).map_err(|e| e.to_string())?;
        let bytes = path.metadata().map_err(|e| e.to_string())?.len();
        let number = |key: &str| {
            meta[key].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("bad {key}"))
        };
        let fps = number("fps")?;
        let gop = number("gop")?;
        if meta["schema"] != "hd-timings-v1"
            || !matches!(
                (number("width")?, number("height")?, fps),
                (1280, 720, 60) | (1920, 1080, 30) | (3840, 2160, 30)
            )
            || !(12..=3 * fps).contains(&gop)
            || meta["video"] != "h264"
            || meta["audio"] != "aac"
            || meta["keyframes"] != json!((0..6 * fps).step_by(gop as usize).collect::<Vec<_>>())
            || meta["frames"] != fps * 6
            || bytes <= 2 * CHUNK
            || bytes > 16 << 20
            || meta["bytes"] != bytes
            || meta["sha256"] != clarp_core::preview::file_sha256(&path).ok_or("clip unreadable")?
        {
            return Err("clip or independent verification receipt mismatch".into());
        }
        println!("perf hd_fixture {meta}");
        Ok(Self { fps, gop, bytes })
    }

    // Targets at exact millisecond boundaries even at 60 Hz. Shift by
    // 100 ms on an IDR, never as far as the next IDR (GOP >= 12).
    fn target(self, tenths: u32) -> u32 {
        let frame = tenths * (self.fps / 10);
        if frame.is_multiple_of(self.gop) { frame + self.fps / 10 } else { frame }
    }

    fn pts(self, frame: u32) -> f64 {
        f64::from(frame) * 1000.0 / f64::from(self.fps)
    }
}

// One white leading edge in exactly one row per column, then even parity.
// Coordinates are in 1280x720 units, centered and contained twice (the
// decoder and the mounted image). Sample away from the central busy glyph.
fn decode(count: u32, mut edge: impl FnMut(u32, bool) -> bool) -> Option<u32> {
    let mut word = 0_u32;
    for bit in 0..10 {
        let high = edge(bit, true);
        if high == edge(bit, false) {
            return None;
        }
        word |= u32::from(high) << bit;
    }
    let frame = word & 511;
    (word.count_ones().is_multiple_of(2) && frame < count).then_some(frame)
}

fn visible(clip: Clip, (x, y, w, h): Rect) -> Option<u32> {
    let scale = (w / 1280.).min(h / 720.);
    decode(6 * clip.fps, |bit, top| {
        let left = x + w / 2. + (96. * bit as f32 - 432.) * scale;
        let row = y + h / 2. + (if top { -24. } else { 24. }) * scale;
        // Undo the text probe's 16/24 and 8/8 px insets.
        headless::has_text_contrast((left - 12. * scale - 16., row - 9., 24. * scale + 40., 18.), 1.)
    })
}

fn gets() -> Vec<Value> {
    requests("GET", PATH)
}

// The fake Host logs requests before writing responses. Require a gapless
// union AND a complete play to EOF, then verify a new mount, all seeks and
// replay without another request. A GET count alone cannot certify this.
fn coverage(rows: &[Value], bytes: u64) -> Option<u64> {
    let mut ranges = Vec::new();
    for row in rows {
        if row["authorization"] != "Bearer probe-token" {
            return None;
        }
        let (lo, hi) = row["range"].as_str()?.strip_prefix("bytes=")?.split_once('-')?;
        let start = lo.parse::<u64>().ok()?;
        let end = hi.parse::<u64>().ok()?.saturating_add(1).min(bytes);
        if start >= end {
            return None;
        }
        ranges.push((start, end));
    }
    ranges.sort_unstable();
    let mut prefix = 0;
    for (start, end) in ranges {
        if start > prefix {
            break;
        }
        prefix = prefix.max(end);
    }
    Some(prefix)
}

fn process_cpu() -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: ts is writable for the duration of clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } != 0 {
        check(false, "cannot measure process CPU");
        return Duration::ZERO;
    }
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

#[derive(Clone, Copy)]
enum Action {
    Open { warm: bool },
    Play { warm: bool },
    Seek { from: u32, to: u32 },
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Open { warm: false } => "cold_open",
            Self::Open { warm: true } => "warm_open",
            Self::Play { warm: false } => "prime_play",
            Self::Play { warm: true } => "warm_play",
            Self::Seek { to: 0, .. } => "rewind",
            Self::Seek { from, to } if from < to => "forward",
            Self::Seek { .. } => "backward",
        }
    }

    fn target(self) -> Option<u32> {
        match self {
            Self::Open { .. } => Some(0),
            Self::Play { .. } => None,
            Self::Seek { to, .. } => Some(to),
        }
    }
}

type Paint = (f64, Option<u32>);

struct Trial {
    started_unix_s: f64,
    start: Instant,
    ui: Duration,
    process: Duration,
    dispatch_ms: f64,
    surface: Option<Rect>,
    paints: Vec<Paint>,
    // First target picture, or first picture crossing five seconds of
    // playback. Wall time is captured before reading pixels or querying UI.
    hit: Option<(f64, u32, f64, f64)>,
    playing: bool,
    settled_since: Option<Instant>,
    gets: usize,
}

impl Trial {
    fn draw(&mut self, clip: Clip, action: Action) {
        let at = ms(self.start.elapsed());
        // Snapshot the clocks before the first image's accessibility lookup.
        // During playback avoid two clock reads on every frame.
        let cpu = self.surface.is_none().then(|| (thread_cpu(), process_cpu()));
        if self.surface.is_none() && crate::window().is_some_and(|w| bridge(&w).get_has_frame()) {
            self.surface = labelled("Synthetic clip");
        }
        let frame = self.surface.and_then(|r| visible(clip, r));
        self.paints.push((at, frame));
        if self.hit.is_none()
            && let Some(n) = frame
            && action.target().map_or(n >= 5 * clip.fps, |target| n == target)
        {
            let (ui, process) = cpu.unwrap_or_else(|| (thread_cpu(), process_cpu()));
            self.hit = Some((at, n, ms(ui.saturating_sub(self.ui)), ms(process.saturating_sub(self.process))));
        }
    }

    fn ready(&mut self, window: &AppWindow, clip: Clip, action: Action) -> bool {
        let b = bridge(window);
        self.playing |= b.get_playing();
        let pos = f64::from(b.get_position()) * 1000.;
        let positioned = match action.target() {
            None => self.playing && pos >= 5800.,
            Some(target) => (pos - clip.pts(target)).abs() < clip.pts(1),
        };
        if self.hit.is_none()
            || !positioned
            || b.get_playing()
            || !b.get_has_frame()
            || !b.get_fullscreen()
            || b.get_preparing()
            || !b.get_message().is_empty()
            || !playback::seek_settled()
        {
            self.settled_since = None;
            return false;
        }
        // State and picture arrive from different threads. Watch for late
        // replacements after settlement, including the final buffer at EOF.
        ms(self.settled_since.get_or_insert_with(Instant::now).elapsed()) >= HOLD_MS
    }

    fn report(&self, window: &AppWindow, clip: Clip, action: Action, ready: bool, baseline: usize) {
        let elapsed = ms(self.start.elapsed());
        let b = bridge(window);
        let after = gets().len();
        let last = labelled("Synthetic clip").and_then(|r| visible(clip, r));
        let mut result = json!({
            "started_unix_s": self.started_unix_s,
            "case": action.name(), "fps": clip.fps, "gop": clip.gop,
            "surface": self.surface, "display_hz": 60, "dispatch_ms": self.dispatch_ms,
            "observation_ms": elapsed, "paints": self.paints.len(), "final_frame": last,
            "gets_before": self.gets, "gets_after": after,
            "position_s": b.get_position(), "duration_s": b.get_duration(),
            "ready": ready, "settled": playback::seek_settled(), "playing": b.get_playing(),
            "message": b.get_message().as_str(), "invalid": self.paints.iter().filter(|p| p.1.is_none()).count(),
            "hit_frame": self.hit.map(|p| p.1), "hit_pts_ms": self.hit.map(|p| clip.pts(p.1)),
            "to_hit_ms": self.hit.map(|p| p.0), "ui_cpu_to_hit_ms": self.hit.map(|p| p.2),
            "process_cpu_to_hit_ms": self.hit.map(|p| p.3),
        });
        let valid = if let Some(target) = action.target() {
            let first = self.paints.iter().find_map(|p| p.1);
            let held = sustained(&self.paints, target, elapsed) && last == Some(target);
            result["first_readable"] = json!(first);
            result["target_frame"] = json!(target);
            result["target_ms"] = json!(clip.pts(target));
            result["held"] = json!(held);
            result["observed_after_hit_ms"] = json!(self.hit.map(|p| elapsed - p.0));
            let clean = match action {
                Action::Seek { from, .. } => {
                    result["from_frame"] = json!(from);
                    result["gop_offset"] = json!(target % clip.gop);
                    result["other_pictures"] = json!(
                        self.paints.iter().filter(|p| p.1.is_some_and(|n| n != from && n != target)).count()
                    );
                    self.paints.iter().all(|p| p.1.is_some())
                }
                _ => first == Some(0),
            };
            held && clean && !self.playing
        } else {
            let motion = Motion::measure(&self.paints, clip.fps * 6);
            let cadence = crate::perf::summarize(motion.intervals.iter().map(|&v| v as f32).collect());
            println!("trace hd_intervals_ms {} {}", action.name(), json!(motion.intervals));
            result["playback"] = json!({
                "changes": motion.intervals.len(), "repeated_paints": motion.repeated,
                "backward": motion.backward, "skipped": motion.skipped,
                "missing_tail": motion.tail, "last_frame": motion.last,
                "missing_total": motion.skipped + motion.tail,
                "first_change_ms": motion.intervals.first(),
                "last_change_ms": motion.intervals.iter().sum::<f64>(),
                "p95_interval_ms": (cadence.count != 0).then_some(cadence.p95),
                "max_interval_ms": motion.intervals.iter().copied().reduce(f64::max),
                "rate": playback::observed_rate(),
            });
            motion.backward == 0
                && motion.invalid == 0
                && last == Some(motion.last)
                && self.playing
                && playback::observed_rate() == Some(1.0)
        };
        let valid = ready
            && valid
            && after > 0
            && (b.get_duration() - 6.).abs() <= 0.025
            && (baseline == 0 || (self.gets == baseline && after == baseline));
        result["valid"] = json!(valid);
        // Preserve all samples in app.log without flooding the check console.
        println!("trace hd_timing {} {}", action.name(), json!(self.paints));
        println!("perf hd_timing {result}");
        check(valid, &format!("{} reached and retained the expected window picture", action.name()));
        if baseline != 0 {
            check(self.gets == baseline && after == baseline, "warm mount issued no new media GET");
        }
    }
}

fn sustained(paints: &[Paint], target: u32, elapsed: f64) -> bool {
    let Some(i) = paints.iter().position(|p| p.1 == Some(target)) else { return false };
    elapsed - paints[i].0 >= HOLD_MS && paints[i..].iter().all(|p| p.1 == Some(target))
}

// Start with the verified paused zero frame. Ignore same-picture draws
// and unreadable strips for cadence. Keep trailing losses separate.
#[derive(Default)]
struct Motion {
    last: u32,
    repeated: u32,
    skipped: u32,
    backward: u32,
    invalid: u32,
    tail: u32,
    intervals: Vec<f64>,
}

impl Motion {
    fn measure(paints: &[Paint], frames: u32) -> Self {
        let mut m = Self::default();
        let mut previous = 0.;
        for &(at, frame) in paints {
            let Some(n) = frame else {
                m.invalid += 1;
                continue;
            };
            if n == m.last {
                m.repeated += 1;
                continue;
            }
            if n < m.last {
                m.backward += 1;
            } else {
                m.skipped += n - m.last - 1;
            }
            m.intervals.push(at - previous);
            m.last = n;
            previous = at;
        }
        m.tail = frames - m.last - 1;
        m
    }
}

fn stage(clip: Clip, action: Action, baseline: Rc<Cell<usize>>, out: Rc<String>) -> Stage {
    let mut trial: Option<Rc<RefCell<Trial>>> = None;
    (
        action.name(),
        Box::new(move |app, window, _| {
            // A failed origin cannot start a new controlled measurement.
            if super::exit_code() != 0 {
                return true;
            }
            if let Some(record) = &trial {
                let mut sample = record.borrow_mut();
                let ready = sample.ready(window, clip, action);
                let timeout = if action.target().is_none() { 12 } else { 5 };
                if !ready
                    && sample.start.elapsed() < Duration::from_secs(timeout)
                    && bridge(window).get_message().is_empty()
                {
                    return false;
                }
                headless::after_draw(None);
                sample.report(window, clip, action, ready, baseline.get());
                if super::exit_code() != 0 || matches!(action, Action::Open { .. }) {
                    shot(&out, action.name());
                }
                if matches!(action, Action::Play { .. }) {
                    playback::close();
                }
                return true;
            }

            let rows = gets();
            let b = bridge(window);
            let surface = match action {
                Action::Open { warm } => {
                    if app.engine.borrow().connection_state() != "live" {
                        return false;
                    }
                    if warm {
                        let covered = coverage(&rows, clip.bytes);
                        println!(
                            "perf hd_coverage {}",
                            json!({
                                "bytes": clip.bytes, "slabs": clip.bytes.div_ceil(CHUNK),
                                "prefix_bytes": covered, "gets": rows.len(),
                                "ranges": rows.iter().map(|r| &r["range"]).collect::<Vec<_>>(),
                            })
                        );
                        check(
                            rows.len() > 1 && covered == Some(clip.bytes),
                            "authenticated ranges cover the entire file before warm open",
                        );
                        baseline.set(rows.len());
                    } else {
                        check(rows.is_empty(), "cold media path starts without GETs");
                    }
                    check(
                        !playback::active()
                            && !b.get_has_frame()
                            && labelled("Synthetic clip").is_none()
                            && playback::saved_position(&video().key).is_none(),
                        "new player, no stale image or resume point",
                    );
                    None
                }
                _ => {
                    let surface = labelled("Synthetic clip");
                    let origin = match action {
                        Action::Seek { from, .. } => from,
                        _ => 0,
                    };
                    let seen = surface.and_then(|r| visible(clip, r));
                    check(
                        seen == Some(origin) && !b.get_playing() && playback::seek_settled(),
                        &format!("{} starts paused at {origin}, saw {seen:?}", action.name()),
                    );
                    surface
                }
            };
            if super::exit_code() != 0 {
                return true;
            }

            let mut request = video();
            request.duration_ms = 6000;
            let record = Rc::new(RefCell::new(Trial {
                started_unix_s: 0.,
                start: Instant::now(),
                ui: Duration::ZERO,
                process: Duration::ZERO,
                dispatch_ms: 0.,
                surface,
                paints: Vec::with_capacity(800),
                hit: None,
                playing: false,
                settled_since: None,
                gets: rows.len(),
            }));
            let draw = record.clone();
            headless::after_draw(Some(Box::new(move || draw.borrow_mut().draw(clip, action))));
            {
                let mut sample = record.borrow_mut();
                sample.process = process_cpu();
                sample.ui = thread_cpu();
                sample.started_unix_s = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
                sample.start = Instant::now();
                match action {
                    Action::Open { .. } => {
                        playback::open(app, request);
                        b.invoke_toggle_fullscreen();
                    }
                    Action::Play { .. } => b.invoke_toggle(),
                    Action::Seek { to, .. } => b.invoke_seek_to((clip.pts(to) / 1000.) as f32),
                }
                sample.dispatch_ms = ms(sample.start.elapsed());
            }
            trial = Some(record);
            false
        }),
    )
}

pub(super) fn run(out: String) {
    if cfg!(debug_assertions)
        || !std::env::var("CLARP_BASE_URL").is_ok_and(|url| super::url_host(&url).is_some())
        || std::env::var("CLARP_TOKEN").as_deref() != Ok("probe-token")
        || std::env::var("CLARP_AUDIO_OUTPUT").as_deref() != Ok("null")
        || std::env::var_os("CLARP_TEST_VIDEO_SOUND_FILE").is_some()
        || std::env::var_os("CLARP_TEST_HOST_LOG").is_none()
        || std::env::var("CLARP_BUDGET_CLOCK").as_deref() != Ok("display")
        || headless::size_from_env() != (1280, 800, 1.)
    {
        check(false, "hd-timings needs the private release check.sh fixture");
        super::finish();
        return;
    }
    let clip = match Clip::load() {
        Ok(c) => c,
        Err(e) => {
            check(false, &format!("hd-timings fixture: {e}"));
            super::finish();
            return;
        }
    };
    quiet(true);
    headless::pace(headless::Pacing { partial: true, hz: 60 });
    let baseline = Rc::new(Cell::new(0));
    let out = Rc::new(out);
    let mut actions =
        vec![Action::Open { warm: false }, Action::Play { warm: false }, Action::Open { warm: true }];
    // Include identical targets approached from both directions, repeated
    // reversals and long jumps. Keep the keyframe reset out of seek results.
    let mut from = 0;
    for tenth in TENTHS {
        let to = clip.target(tenth);
        actions.push(Action::Seek { from, to });
        from = to;
    }
    actions.push(Action::Seek { from, to: 0 });
    actions.push(Action::Play { warm: true });
    let mut stages: Vec<Stage> =
        actions.into_iter().map(|a| stage(clip, a, baseline.clone(), out.clone())).collect();
    stages.push((
        "check warm playback traffic",
        Box::new(move |_, _, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            headless::after_draw(None);
            playback::close();
            let final_count = gets().len();
            check(
                baseline.get() > 1 && baseline.get() == final_count,
                &format!("media GETs at warm open {} and after close {final_count}", baseline.get()),
            );
            quiet(false);
            headless::pace(headless::Pacing::default());
            true
        }),
    ));
    run_stages(stages);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schedule_has_eight_non_keyframes_in_each_direction() {
        for fps in [30, 60] {
            for gop in 12..=3 * fps {
                let clip = Clip { fps, gop, bytes: 0 };
                let mut from = 0;
                let mut forward = 0;
                for tenth in TENTHS {
                    let to = clip.target(tenth);
                    assert!(to != from && to < fps * 6 && !to.is_multiple_of(gop));
                    assert_eq!(clip.pts(to).fract(), 0.);
                    forward += usize::from(to > from);
                    from = to;
                }
                assert_eq!(forward, 8);
            }
        }
    }

    #[test]
    fn rejects_bad_parity_torn_pairs_and_out_of_range_frames() {
        for n in 0_u32..512 {
            let word = n | ((n.count_ones() & 1) << 9);
            let read = |w: u32| decode(360, |i, top| (w & (1 << i) != 0) == top);
            assert_eq!(read(word), (n < 360).then_some(n));
            assert_eq!(read(word ^ 1), None);
        }
        assert_eq!(decode(180, |i, top| i == 7 || !top), None);
    }

    #[test]
    fn a_duplicate_or_out_of_order_tail_cannot_cover_a_hole() {
        let row = |range: &str| json!({"authorization":"Bearer probe-token", "range":range});
        let mut rows = vec![row("bytes=8-15"), row("bytes=0-3"), row("bytes=8-15")];
        assert_eq!(coverage(&rows, 10), Some(4));
        rows.push(row("bytes=3-7"));
        assert_eq!(coverage(&rows, 10), Some(10));
        rows.push(row("bytes=7-5"));
        assert_eq!(coverage(&rows, 10), None);
    }

    #[test]
    fn a_transient_match_is_not_a_settled_seek() {
        let mut paints = vec![(10., Some(1)), (20., Some(3))];
        assert!(!sustained(&paints, 3, 319.));
        assert!(sustained(&paints, 3, 320.));
        paints.extend([(30., None), (45., Some(3))]);
        assert!(!sustained(&paints, 3, 500.));
    }

    #[test]
    fn repaint_and_invalid_strip_do_not_break_a_stall() {
        let m = Motion::measure(
            &[(1., Some(0)), (4., Some(2)), (6., None), (8., Some(2)), (14., Some(5)), (20., Some(4))],
            8,
        );
        assert_eq!((m.repeated, m.invalid, m.skipped, m.backward, m.tail), (2, 1, 3, 1, 3));
        assert_eq!(m.intervals, [4., 10., 6.]);
    }
}
