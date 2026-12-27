//! The app's own startup clock: when the roster arrived, when the explorer
//! listed every agent and showed every portrait, when the first chat had
//! rows, and what each chat-list rebuild and each engine wake cost the UI
//! thread. The `startup` check reads it; `CLARP_PERF_LOG=1` prints each
//! rebuild and wake as it happens. Every frame drawn (headless, or the real
//! window's redraws) also lands in the minute's frame clock that the
//! `memory {...}` line reports.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static LAUNCHED: OnceLock<Instant> = OnceLock::new();

/// Starts the clock (first thing in `main`).
pub fn launched() {
    LAUNCHED.get_or_init(Instant::now);
}

/// Time since launch.
pub fn now() -> Duration {
    LAUNCHED.get_or_init(Instant::now).elapsed()
}

#[derive(Debug, Clone)]
pub struct Event {
    pub at: Duration,
    pub took: Duration,
    pub what: String,
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub snapshot: Option<Duration>,
    pub explorer_complete: Option<Duration>,
    pub portraits_complete: Option<Duration>,
    pub first_chat: Option<Duration>,
    /// Chat-list rebuilds: what asked for them and their rows.
    pub rebuilds: Vec<Event>,
    /// Engine wakes and commands: the UI thread's work per `pump`.
    pub wakes: Vec<Event>,
    /// Frames the (headless) software renderer drew.
    pub frames: Vec<Event>,
    /// Per frame (as `frames`): the share of the window it repainted, 0 to 1.
    pub frame_dirty: Vec<f32>,
    /// Per frame: the rectangles it repainted (x, y, width, height; px).
    pub frame_rects: Vec<Vec<[u32; 4]>>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

fn logging() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLARP_PERF_LOG").is_ok_and(|v| !v.is_empty() && v != "0"))
}

pub fn stats() -> Stats {
    STATS.with(|s| s.borrow().clone())
}

/// Time spent in UI wakes after an input callback returned, and in the
/// most recent paint. Avoid copying a long run's entire history per sample.
#[cfg(feature = "e2e")]
pub(crate) fn feedback_cost(since: Duration) -> (u128, u128) {
    STATS.with(|s| {
        let stats = s.borrow();
        let wakes = stats.wakes.iter().rev().take_while(|event| event.at >= since)
            .map(|event| event.took.as_nanos()).sum();
        let paint = stats.frames.last().map_or(0, |event| event.took.as_nanos());
        (wakes, paint)
    })
}

// Only the headless checks read the event history. In a long-lived window,
// even a short label per wake would grow for the life of the process.
fn record(
    started: Instant,
    kind: &str,
    what: impl FnOnce() -> String,
    history: fn(&mut Stats) -> &mut Vec<Event>,
) {
    let log = logging();
    if !log && !cfg!(feature = "e2e") {
        return;
    }
    let what = what();
    let event = Event { at: now(), took: started.elapsed(), what };
    if log {
        eprintln!("perf: {kind} {:.2} ms at {} ms ({})", ms(event.took), event.at.as_millis(), event.what);
    }
    if cfg!(feature = "e2e") {
        STATS.with(|s| history(&mut s.borrow_mut()).push(event));
    }
}

pub fn rebuilt(started: Instant, what: impl FnOnce() -> String) {
    record(started, "rebuild", what, |s| &mut s.rebuilds);
}

thread_local! {
    static PRESENTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A pane's transcript was built from its chat's rows.
pub fn transcript_presented() {
    PRESENTED.with(|p| p.set(p.get().wrapping_add(1)));
}

/// Transcripts built so far.
#[cfg(feature = "e2e")]
pub fn presented() -> usize {
    PRESENTED.with(std::cell::Cell::get)
}

pub fn woke(started: Instant, what: impl FnOnce() -> String) {
    record(started, "wake", what, |s| &mut s.wakes);
}

/// A headless frame drawn since `started`, repainting `rects`, `dirty` of
/// the window.
pub fn drawn(started: Instant, dirty: f32, rects: Vec<[u32; 4]>) {
    let event = Event { at: now(), took: started.elapsed(), what: String::new() };
    frame_took(event.took);
    STATS.with(|s| {
        let mut stats = s.borrow_mut();
        stats.frames.push(event);
        stats.frame_dirty.push(dirty);
        stats.frame_rects.push(rects);
    });
}

/// The minute's frame times (ms), for the `memory {...}` line; bounded.
const MINUTE_FRAMES: usize = 50_000;

thread_local! {
    static MINUTE: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    /// When the real window's current redraw started.
    static REDRAW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn frame_took(took: Duration) {
    MINUTE.with(|m| {
        let mut minute = m.borrow_mut();
        if minute.len() < MINUTE_FRAMES {
            minute.push(ms(took) as f32);
        }
    });
}

/// The window system asked the real window to redraw: the frame starts.
pub fn redraw_started() {
    REDRAW.with(|r| r.set(Some(Instant::now())));
}

// Record completion times separately from submission durations so a
// vsync wait outside the paint call is included in frame pacing.
#[cfg(feature = "e2e")]
thread_local! {
    static PROBE: RefCell<Option<Vec<(Instant, Duration)>>> = const { RefCell::new(None) };
}

#[cfg(feature = "e2e")]
pub fn probe_redraws(enable: bool) -> Vec<(Instant, Duration)> {
    PROBE.replace(enable.then(Vec::new)).unwrap_or_default()
}

/// The real window's redraw is over (the first thing the event loop runs
/// after it).
pub fn redraw_finished() {
    if let Some(started) = REDRAW.with(std::cell::Cell::take) {
        let elapsed = started.elapsed();
        frame_took(elapsed);
        #[cfg(feature = "e2e")]
        PROBE.with_borrow_mut(|probe| {
            if let Some(samples) = probe {
                samples.push((Instant::now(), elapsed));
            }
        });
    }
}

/// Frames drawn since the last call: how many, and their mean, 95th
/// percentile and longest time in ms.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FrameSummary {
    pub count: usize,
    pub mean: f32,
    pub p95: f32,
    pub max: f32,
}

pub fn take_frames() -> FrameSummary {
    summarize(MINUTE.with(|m| std::mem::take(&mut *m.borrow_mut())))
}

pub fn summarize(mut times: Vec<f32>) -> FrameSummary {
    if times.is_empty() {
        return FrameSummary::default();
    }
    times.sort_by(f32::total_cmp);
    let count = times.len();
    let p95 = times[((count as f32 * 0.95).ceil() as usize).clamp(1, count) - 1];
    FrameSummary { count, mean: times.iter().sum::<f32>() / count as f32, p95, max: times[count - 1] }
}

/// The calling thread's CPU time so far (user and system): the UI thread's,
/// called from it.
#[cfg(windows)]
pub fn thread_cpu() -> Duration {
    Duration::from_nanos(crate::platform::diagnostics::cpu_time(true).unwrap_or_default() as u64 * 100)
}

#[cfg(unix)]
pub fn thread_cpu() -> Duration {
    // SAFETY: clock_gettime fills the zeroed timespec it is given.
    let mut time: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } != 0 {
        eprintln!("perf: clock_gettime: {}", std::io::Error::last_os_error());
        return Duration::ZERO;
    }
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Marks a milestone the first time it is reached.
pub fn reached(milestone: fn(&mut Stats) -> &mut Option<Duration>, name: &str) {
    STATS.with(|s| {
        let mut stats = s.borrow_mut();
        let slot = milestone(&mut stats);
        if slot.is_none() {
            *slot = Some(now());
            if logging() {
                eprintln!("perf: {name} at {} ms", now().as_millis());
            }
        }
    });
}

pub fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Splits one piece of work into timed laps for `CLARP_PERF_LOG`: `lap`
/// after each part, `done` prints them on one line.
pub struct Laps {
    last: Instant,
    laps: Vec<(&'static str, Duration)>,
}

impl Laps {
    pub fn new() -> Self {
        Self { last: Instant::now(), laps: Vec::new() }
    }

    pub fn lap(&mut self, name: &'static str) {
        if logging() {
            self.laps.push((name, self.last.elapsed()));
            self.last = Instant::now();
        }
    }

    pub fn done(self, what: &str) {
        if logging() {
            let parts: Vec<String> = self.laps.iter().map(|(name, took)| format!("{name} {:.2}", ms(*took))).collect();
            eprintln!("perf: {what}: {}", parts.join(", "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameSummary, summarize};

    #[test]
    fn only_checks_retain_history_and_only_observers_format_labels() {
        let before = super::stats();
        let mut labels = 0;
        for _ in 0..128 {
            let mut label = || {
                labels += 1;
                "Conversation".to_owned()
            };
            super::woke(std::time::Instant::now(), &mut label);
            super::rebuilt(std::time::Instant::now(), label);
        }
        let after = super::stats();
        let retained = if cfg!(feature = "e2e") { 128 } else { 0 };
        assert_eq!(after.wakes.len() - before.wakes.len(), retained);
        assert_eq!(after.rebuilds.len() - before.rebuilds.len(), retained);
        assert_eq!(labels, if super::logging() { 256 } else { retained * 2 });
    }

    #[test]
    fn frame_summary_reads_mean_p95_and_longest() {
        assert_eq!(summarize(Vec::new()), FrameSummary::default());
        let times: Vec<f32> = (1..=100).map(|n| n as f32).collect();
        let summary = summarize(times);
        assert_eq!((summary.count, summary.mean, summary.p95, summary.max), (100, 50.5, 95.0, 100.0));
        assert_eq!(summarize(vec![4.0]).p95, 4.0);
    }
}
