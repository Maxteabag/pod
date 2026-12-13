//! A drag owns only the player that admitted it. The UI tracks every motion
//! while the decoder gets at most one preview per frame. Only release seeks
//! exactly and records a resume position.

use std::time::{Duration, Instant};

use super::{Kind, NOW, PlaybackBridge, card, client, mpv, seek_to};
use slint::ComponentHandle;

const PREVIEW_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
const RATES: [f64; 4] = [1.0, 1.25, 1.5, 2.0];

#[derive(Default)]
pub(super) struct Drag {
    pub(super) origin: f64,
    resume: bool,
    previewed: Option<(Instant, f64)>,
    pending: Option<(Instant, f64)>,
    retried: bool,
    timer: Option<slint::Timer>,
}

#[derive(Debug, PartialEq)]
enum Held {
    Idle,
    Wait(Duration),
    Preview(f64),
}

impl Drag {
    fn due(&mut self, now: Instant, target: f64) -> bool {
        self.retried = false;
        if let Some((last, sent)) = self.previewed
            && now.duration_since(last) < PREVIEW_FRAME
        {
            self.pending = (sent != target).then_some((now, target));
            return false;
        }
        self.pending = None;
        self.previewed = Some((now, target));
        true
    }

    // Keep the usual leading previews while moving. Only send the last
    // suppressed position if the pointer rests for a full frame.
    fn held(&mut self, now: Instant, resident: impl FnOnce() -> Result<bool, mpv::CacheBusy>) -> Held {
        let Some((at, target)) = self.pending else { return Held::Idle };
        let wait = PREVIEW_FRAME.saturating_sub(now.duration_since(at));
        if !wait.is_zero() {
            return Held::Wait(wait);
        }
        let ready = resident();
        // A range write can overlap the final wake on a paused player.
        // Let it finish without blocking the UI or postponing a new motion.
        if ready.is_err() && !self.retried {
            self.retried = true;
            return Held::Wait(Duration::from_millis(1));
        }
        self.pending = None;
        if !matches!(ready, Ok(true)) {
            return Held::Idle;
        }
        self.previewed = Some((now, target));
        Held::Preview(target)
    }

    fn arm(&mut self, generation: u64, wait: Duration) {
        // Slint timers use whole milliseconds. Recheck the elapsed time
        // on wake. The drag owns the timer and its only pending target.
        self.timer.get_or_insert_default().start(
            slint::TimerMode::SingleShot,
            wait + Duration::from_millis(1),
            move || preview_held(generation),
        );
    }
}

fn preview_held(generation: u64) {
    NOW.with_borrow_mut(|slot| {
        let Some(p) = slot.as_mut() else { return };
        if p.generation != generation || p.kind != Kind::Video || !p.state.loaded {
            return;
        }
        let Some(app) = crate::app() else { return };
        if !card::reusable(&app, p) {
            return;
        }
        let Some((player, drag)) = p.video.as_ref().zip(p.drag.as_mut()) else { return };
        // Stream keeps its entire opening slab for a one-slab file. With
        // more slabs a cache hit now could be evicted before mpv reads it.
        let resident = || {
            client::resident_clip(&p.path, mpv::CHUNK as usize)
                .map(|clip| clip.is_some_and(|clip| clip.source.is_some() && clip.chunks.len() == 1))
        };
        match drag.held(Instant::now(), resident) {
            Held::Idle => {}
            Held::Wait(left) => drag.arm(generation, left),
            Held::Preview(target) => player.preview_at(target),
        }
    });
}

pub(super) fn install(bridge: &PlaybackBridge<'_>) {
    bridge.on_preview_seek(|seconds, start| preview(f64::from(seconds), start));
    bridge.on_finish_seek(|seconds, cancel| finish(f64::from(seconds), cancel));
    bridge.on_cycle_rate(|| {
        cycle_rate();
    });
}

fn preview(seconds: f64, start: bool) {
    if !seconds.is_finite() {
        return;
    }
    NOW.with(|slot| {
        let mut now = slot.borrow_mut();
        let Some(p) = now.as_mut() else { return };
        if p.state.failed.is_some() || (p.video.is_none() && p.ticker.is_none()) {
            return;
        }
        let duration = if p.state.duration > 0.0 {
            p.state.duration
        } else {
            p.length
        };
        if duration <= 0.0 || (!start && p.drag.is_none()) {
            return;
        }
        let video = p
            .video
            .as_ref()
            .filter(|_| p.kind == Kind::Video && p.state.loaded);
        let drag = p.drag.get_or_insert_with(|| {
            let resume = video.is_some() && !p.state.paused && !p.state.ended;
            if resume && let Some(player) = video {
                player.set_paused(true);
            }
            Drag {
                origin: p.state.position,
                resume,
                ..Default::default()
            }
        });
        #[cfg(feature = "e2e")]
        crate::e2e::scrub_timing::input(seconds, start);
        if let Some(player) = video {
            let target = seconds.clamp(0.0, duration);
            if drag.due(Instant::now(), target) {
                if let Some(timer) = &drag.timer {
                    timer.stop();
                }
                player.preview_at(target);
            } else if drag.pending.is_some() && drag.timer.as_ref().is_none_or(|t| !t.running()) {
                drag.arm(p.generation, PREVIEW_FRAME);
            }
        }
    });
}

fn finish(seconds: f64, cancel: bool) {
    let Some(drag) = NOW.with(|slot| slot.borrow_mut().as_mut()?.drag.take()) else {
        return;
    };
    #[cfg(feature = "e2e")]
    crate::e2e::scrub_timing::finish(seconds, cancel);
    // Retire any held preview before issuing the final seek.
    drop(drag.timer);
    if cancel || !seconds.is_finite() {
        // Neither an audio drag nor a drag on an unloaded item moved the decoder.
        if drag.previewed.is_some() {
            seek_to(drag.origin);
        }
    } else {
        seek_to(seconds);
    }
    if drag.resume {
        NOW.with(|slot| {
            if let Some(player) = slot.borrow().as_ref().and_then(|p| p.video.as_ref()) {
                player.set_paused(false);
            }
        });
    }
}

pub(super) fn toggle_during_drag() -> bool {
    NOW.with(|now| {
        let mut now = now.borrow_mut();
        let Some(drag) = now
            .as_mut()
            .and_then(|p| p.drag.as_mut())
            .filter(|d| d.previewed.is_some())
        else {
            return false;
        };
        drag.resume = !drag.resume;
        true
    })
}

fn next_rate(current: f64) -> f64 {
    RATES
        .into_iter()
        .find(|rate| *rate > current)
        .unwrap_or(RATES[0])
}

pub(super) fn cycle_rate() -> bool {
    let rate = NOW.with(|slot| {
        let mut now = slot.borrow_mut();
        let p = now.as_mut()?;
        if p.state.failed.is_some() || (p.video.is_none() && p.ticker.is_none()) {
            return None;
        }
        p.rate = next_rate(p.rate);
        if let Some(player) = &p.video {
            player.set_speed(p.rate);
        } else {
            crate::platform::audio::with(|audio| audio.set_media_rate(&p.artifact, p.rate));
        }
        Some(p.rate)
    });
    if let Some(rate) = rate
        && let Some(window) = crate::window()
    {
        let bridge = window.global::<PlaybackBridge>();
        bridge.set_rate(rate as f32);
        super::floating::state(&bridge);
    }
    rate.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_steps_return_to_normal() {
        let mut rate = 1.0;
        for expected in [1.25, 1.5, 2.0, 1.0] {
            rate = next_rate(rate);
            assert_eq!(rate, expected);
        }
    }

    #[test]
    fn motion_within_one_frame_does_not_queue_more_previews() {
        let mut drag = Drag {
            origin: 2.0,
            ..Default::default()
        };
        let now = Instant::now();
        assert!(drag.due(now, 3.0));
        for i in 1..16 {
            assert!(!drag.due(now + Duration::from_millis(i), i as f64));
        }
        assert!(drag.due(now + PREVIEW_FRAME, 16.0));
        assert_eq!(drag.held(now + PREVIEW_FRAME * 2, || panic!()), Held::Idle);
        assert_eq!(drag.origin, 2.0);
    }

    #[test]
    fn a_hold_keeps_only_the_latest_motion_and_waits_for_quiet() {
        let now = Instant::now();
        for (from, to) in [(1.2, 10.4), (10.4, 1.2)] {
            let mut drag = Drag::default();
            assert!(drag.due(now, from));
            assert!(!drag.due(now + Duration::from_millis(4), 6.0));
            let last = now + Duration::from_millis(12);
            assert!(!drag.due(last, to));
            assert_eq!(
                drag.held(now + PREVIEW_FRAME, || panic!()),
                Held::Wait(Duration::from_millis(12))
            );
            let quiet = last + PREVIEW_FRAME;
            assert_eq!(drag.held(quiet, || Ok(true)), Held::Preview(to));
            assert_eq!(drag.held(quiet, || panic!()), Held::Idle);
            assert!(!drag.due(quiet + Duration::from_millis(8), from));
        }
    }

    #[test]
    fn one_contended_wake_retries_only_the_current_suppressed_target() {
        let mut drag = Drag::default();
        let now = Instant::now();
        let quiet = now + PREVIEW_FRAME;
        let retry = quiet + Duration::from_millis(2);
        assert!(drag.due(now, 1.0));
        assert!(!drag.due(now, 5.0));
        assert!(matches!(drag.held(quiet, || Err(mpv::CacheBusy)), Held::Wait(_)));
        assert_eq!(drag.held(retry, || Ok(true)), Held::Preview(5.0));
        assert_eq!(drag.held(retry, || panic!()), Held::Idle);

        assert!(!drag.due(retry, 6.0));
        let later = retry + PREVIEW_FRAME;
        assert!(matches!(drag.held(later, || Err(mpv::CacheBusy)), Held::Wait(_)));
        assert_eq!(drag.held(later, || Err(mpv::CacheBusy)), Held::Idle);
        assert_eq!(drag.held(later, || panic!()), Held::Idle);

        assert!(drag.due(later, 7.0));
        assert!(!drag.due(later, 8.0));
        assert!(matches!(drag.held(later + PREVIEW_FRAME, || Err(mpv::CacheBusy)), Held::Wait(_)));
        assert!(drag.due(later + PREVIEW_FRAME, 9.0));
        assert_eq!(drag.held(later + PREVIEW_FRAME * 2, || panic!()), Held::Idle);
    }

    #[test]
    fn cache_miss_drops_the_hold_without_delaying_the_next_normal_preview() {
        let mut drag = Drag::default();
        let now = Instant::now();
        assert!(drag.due(now, 1.0));
        assert!(!drag.due(now, 8.0));
        let quiet = now + PREVIEW_FRAME;
        assert_eq!(drag.held(quiet, || Ok(false)), Held::Idle);
        assert_eq!(drag.held(quiet, || panic!()), Held::Idle);
        assert!(drag.due(quiet, 9.0));
    }

    #[test]
    fn returning_to_the_sent_target_or_replacing_the_drag_discards_the_hold() {
        let mut drag = Drag::default();
        let now = Instant::now();
        assert!(drag.due(now, 1.0));
        assert!(!drag.due(now, 8.0));
        assert!(!drag.due(now, 1.0));
        assert_eq!(drag.held(now + PREVIEW_FRAME, || panic!()), Held::Idle);
        assert!(!drag.due(now, 5.0));
        let ended = std::mem::take(&mut drag);
        assert!(ended.pending.is_some());
        assert_eq!(drag.held(now + PREVIEW_FRAME, || panic!()), Held::Idle);
        assert!(drag.due(now, 9.0));
    }
}
