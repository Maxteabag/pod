//! All calculations run after capture. The renderer's complete history is
//! indexed by the headless buffer's render counter. No warm-up, empty,
//! over-budget or late draw *inside* a measurement is discarded.

use std::cell::RefCell;

use serde_json::{Value, json};

use crate::e2e::{budget_checks::FRAME_BUDGET, check, live_checks::NO_SHIMMER_FPS};
use crate::perf::{self, Stats, ms};
use crate::{App, headless};

use super::trace::{Stamp, Trace};
use super::{Case, DRAFT, HZ, IDLE, TAIL};

pub(super) const REFRESH_MS: f64 = 1000. / HZ as f64;
pub(super) const IDLE_PERCENT: f64 = 1.;

struct Distribution(Vec<f64>);

impl Distribution {
    fn of(values: impl Iterator<Item = f64>) -> Self {
        let mut values: Vec<_> = values.collect();
        values.sort_by(f64::total_cmp);
        Self(values)
    }

    fn percentile(&self, percent: usize) -> Option<f64> {
        let rank = (self.0.len() * percent).div_ceil(100);
        rank.checked_sub(1).map(|index| self.0[index])
    }

    fn json(&self) -> Value {
        let n = self.0.len();
        json!({
            "count": n,
            "mean": (n > 0).then(|| self.0.iter().sum::<f64>() / n as f64),
            "p50": self.percentile(50), "p95": self.percentile(95),
            "p99": self.percentile(99), "max": self.0.last(),
        })
    }
}

struct Window {
    wall_ms: f64,
    process_ms: f64,
    thread_ms: f64,
    renders: usize,
    partial: usize,
    empty: usize,
    dirty_sum: f64,
    render_ms: Distribution,
}

impl Window {
    fn between(start: Stamp, end: Stamp, history: &Stats) -> Result<Self, String> {
        let wall_ms = ms(end.wall.duration_since(start.wall));
        let process_ms = ms(end
            .process
            .checked_sub(start.process)
            .ok_or("process CPU regressed")?);
        let thread_ms = ms(end.ui.checked_sub(start.ui).ok_or("thread CPU regressed")?);
        if wall_ms <= 0. || process_ms <= 0. || thread_ms <= 0. {
            return Err("empty timing interval or inactive CPU clock".into());
        }
        let range = start.renders..end.renders;
        let dirty = &history.frame_dirty[range.clone()];
        let render_ms = Distribution::of(history.frames[range].iter().map(|f| ms(f.took)));
        Ok(Self {
            wall_ms,
            process_ms,
            thread_ms,
            renders: dirty.len(),
            partial: dirty.iter().filter(|&&d| d > 0. && d < 1.).count(),
            empty: dirty.iter().filter(|&&d| d == 0.).count(),
            dirty_sum: dirty.iter().map(|&d| f64::from(d)).sum(),
            render_ms,
        })
    }

    fn rate(&self, count: usize) -> f64 {
        count as f64 * 1000. / self.wall_ms
    }

    fn cpu_percent(&self, cpu_ms: f64) -> f64 {
        cpu_ms * 100. / self.wall_ms
    }

    fn json(&self) -> Value {
        json!({
            "wallMs": self.wall_ms, "wallFps": self.rate(self.renders), "renders": self.renders,
            "processCpuMs": self.process_ms, "processCpuPercent": self.cpu_percent(self.process_ms),
            "uiThreadCpuMs": self.thread_ms, "uiThreadCpuPercent": self.cpu_percent(self.thread_ms),
            "partialRenders": self.partial, "emptyRenders": self.empty,
            "fullRenders": self.renders - self.partial - self.empty,
            "meanDirtyFraction": (self.renders > 0).then(|| self.dirty_sum / self.renders as f64),
            "renderMs": self.render_ms.json(),
            "overRefresh": self.render_ms.0.iter().filter(|&&ms| ms > REFRESH_MS).count(),
        })
    }
}

pub(super) fn finish(recording: &RefCell<Trace>, app: &App, moving: bool) -> Result<Value, String> {
    let end = Stamp::read();
    let profile_to = super::super::monotonic();
    headless::after_draw(None);
    headless::pace(super::PARTIAL);
    let end = end?;
    let trace = recording.borrow();
    if let Some(error) = &trace.error {
        return Err(error.clone());
    }
    let start = trace.start;
    let case = trace.case;
    let name = case.name();
    // Match the interval format consumed by tests/budget-profile.sh.
    println!(
        "perf budget window theme-{name} {:.6} {profile_to:.6} {}",
        trace.profile_from,
        std::process::id(),
    );
    let history = perf::stats();
    if end.renders != history.frames.len()
        || end.renders != history.frame_dirty.len()
        || end.renders != history.frame_rects.len()
        || start.renders + trace.draws.len() != end.renders
    {
        return Err(format!("{name} render counters disagree"));
    }

    let active_end = trace.activity_end.unwrap_or(end);
    let active = Window::between(start, active_end, &history)?;
    let total = Window::between(start, end, &history)?;
    let tail = trace
        .activity_end
        .map(|at| Window::between(at, end, &history))
        .transpose()?;
    let mut samples = Vec::with_capacity(total.renders);
    let mut latencies = Vec::with_capacity(case.inputs());
    let mut gaps = Vec::with_capacity(active.renders);
    let mut previous = start;
    let mut presented = 0;
    let mut changes = 0;
    let mut rows_crossed = false;
    let (mut low, mut high) = (trace.initial_offset, trace.initial_offset);
    let mut drafts_match = true;

    for (i, draw) in trace.draws.iter().enumerate() {
        let index = start.renders + i;
        let stamp = draw.end;
        let dirty = history.frame_dirty[index];
        if stamp.renders != index + 1
            || !(0.0..=1.0).contains(&dirty)
            || !draw.offset.is_finite()
            || stamp.process < previous.process
            || stamp.ui < previous.ui
        {
            return Err(format!("invalid {name} render sample {index}"));
        }
        let at = stamp.wall.duration_since(start.wall);
        let gap = ms(stamp.wall.duration_since(previous.wall));
        let hit = trace.target.painted(&history.frame_rects[index]);
        if i < active.renders {
            gaps.push(gap);
            low = low.min(draw.offset);
            high = high.max(draw.offset);
            if i > 0 && (draw.offset - trace.draws[i - 1].offset).abs() > 0.5 {
                changes += 1;
            }
            rows_crossed |= draw.top != trace.draws[0].top;
            if hit && draw.inputs > latencies.len() {
                // Multiple inputs drawn together have one presentation.
                // Charge every one the delay from its original deadline.
                presented += 1;
                for index in latencies.len()..draw.inputs {
                    latencies.push(ms(at.saturating_sub(case.due(index))));
                }
                if case == Case::Typing && draw.draft_bytes != draw.inputs {
                    drafts_match = false;
                }
            }
        }
        samples.push(json!({
            "render": stamp.renders, "elapsedMs": ms(at), "gapMs": gap,
            "renderMs": ms(history.frames[index].took), "dirtyFraction": dirty,
            "processCpuSinceStartMs": ms(stamp.process - start.process),
            "uiThreadCpuSinceStartMs": ms(stamp.ui - start.ui),
            "targetPainted": hit, "inputs": draw.inputs, "offset": draw.offset, "top": draw.top,
            "draftBytes": draw.draft_bytes,
        }));
        previous = stamp;
    }

    let latency = Distribution::of(latencies.into_iter());
    let fps = active.rate(active.renders);
    let presented_fps = active.rate(presented);
    let process = active.cpu_percent(active.process_ms);
    let thread = active.cpu_percent(active.thread_ms);
    let span = high - low;
    let mut failures = Vec::new();
    let mut require = |ok: bool, reason: &'static str| {
        if !ok {
            failures.push(reason);
        }
    };
    require(
        trace.foreground,
        "chat was obscured or backgrounded, or lost idle focus",
    );
    if case == Case::Idle {
        require(active.wall_ms >= ms(IDLE), "idle sample too short");
        require(
            process < IDLE_PERCENT && thread < IDLE_PERCENT,
            "idle CPU must be below 1% of one core",
        );
        require(fps <= NO_SHIMMER_FPS, "continuous redraw while idle");
        require(
            app.active_report().composer_focused
                && app.active_report().at_end
                && app.active_draft().is_empty()
                && span <= 0.5,
            "idle chat moved or lost focus",
        );
    } else {
        require(
            trace.dispatched.len() == case.inputs(),
            "input schedule incomplete",
        );
        require(
            presented == case.inputs(),
            "input coalesced or missing a target repaint",
        );
        require(active.partial > 0, "no partial repaints");
        require(
            tail.as_ref().is_some_and(|w| w.wall_ms >= ms(TAIL)),
            "missing post-input tail",
        );
        require(
            latency.percentile(95).is_some_and(|v| v <= REFRESH_MS),
            "input-to-paint p95 over one refresh",
        );
        let limit = if case == Case::Typing {
            FRAME_BUDGET
        } else {
            REFRESH_MS
        };
        require(
            active.render_ms.percentile(95).is_some_and(|v| v < limit),
            "active render p95 over budget",
        );
        require(
            total.render_ms.percentile(95).is_some_and(|v| v < limit),
            "render p95 including tail over budget",
        );
        if case == Case::Scroll {
            require(
                !moving
                    && trace
                        .lifted
                        .is_some_and(|lift| end.wall.duration_since(lift) >= TAIL),
                "touchpad gesture did not end and settle",
            );
            require(
                fps >= f64::from(HZ) && presented_fps >= f64::from(HZ),
                "scrolling below 60 fps",
            );
            require(
                changes + 1 >= case.inputs()
                    && rows_crossed
                    && span > 300.
                    && !app.active_report().at_end,
                "chat did not scroll throughout the gesture",
            );
        } else {
            require(
                drafts_match && app.active_draft() == DRAFT && app.active_report().composer_focused,
                "keystrokes did not reach the focused composer",
            );
        }
    }

    println!(
        "perf theme {name}: {fps:.3} fps, {} renders, {presented} input paints, render p95 {:?} ms, CPU {process:.3}% process / {thread:.3}% UI",
        active.renders,
        active.render_ms.percentile(95),
    );
    check(
        failures.is_empty(),
        &format!("theme budget {name} {failures:?}"),
    );
    let area = trace.target;
    Ok(json!({
        "passed": failures.is_empty(), "errors": failures, "active": active.json(),
        "tail": tail.as_ref().map(Window::json), "includingTail": total.json(),
        "inputHz": case.rate(), "expectedInputs": case.inputs(),
        "inputMs": trace.dispatched.iter().copied().map(ms).collect::<Vec<_>>(),
        "inputPaints": presented, "inputPaintFps": presented_fps,
        "scheduledToPaintMs": latency.json(),
        "lateInputs": latency.0.iter().filter(|&&v| v > REFRESH_MS).count(),
        "renderGapMs": Distribution::of(gaps.into_iter()).json(),
        "unobstructed": trace.foreground,
        "touchpadLiftMs": trace.lifted.map(|lift| ms(lift.duration_since(start.wall))),
        "motionSettled": !moving, "crossedRows": rows_crossed,
        "targetLogicalXYWH": [area.x, area.y, area.width, area.height],
        "initialOffset": trace.initial_offset, "offsetChanges": changes, "offsetRange": span,
        "finalDraftBytes": app.active_draft().len(), "samples": samples,
    }))
}
