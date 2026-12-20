//! A drag owns only the player that admitted it. The UI tracks every motion
//! while the decoder gets at most one preview per frame. Release and cancel
//! hand the playback choice to the final exact seek.

use crate::control::bindings::*;
use std::time::{Duration, Instant};

use super::{Kind, NOW, PlaybackBridge, card, client, mpv, seek};
use slint::ComponentHandle;

const PREVIEW_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
const RATES: [f64; 4] = [1.0, 1.25, 1.5, 2.0];

#[derive(Default)]
pub(super) struct Drag {
    pub(super) origin: f64,
    resume: Option<bool>,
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
    bridge.bind_preview_seek(|seconds, start| preview(f64::from(seconds), start));
    bridge.bind_finish_seek(|seconds, cancel| seek::finish(f64::from(seconds), cancel));
    bridge.bind_cycle_rate(|| {
        cycle_rate();
    });
}

impl Drag {
    pub(super) fn previewed(&self) -> bool {
        self.previewed.is_some()
    }

    fn ready(&mut self, state: &mpv::State, seek: &seek::Intent) -> bool {
        if !state.loaded {
            return false;
        }
        if !self.previewed() {
            self.resume = self.resume.or(seek.resume());
            self.observe(state);
        }
        true
    }

    fn observe(&mut self, state: &mpv::State) {
        if state.ended {
            if !self.previewed() {
                self.resume.get_or_insert(false);
            }
        } else if state.pause_observed || !state.paused {
            self.resume.get_or_insert(!state.paused);
        }
    }

    pub(super) fn update(&mut self, state: &mut mpv::State) {
        self.observe(state);
        state.position = self.origin;
        state.ended = false;
    }

    pub(super) fn finish(self, seconds: f64, cancel: bool) -> Option<seek::Request> {
        #[cfg(feature = "e2e")]
        crate::e2e::scrub_timing::finish(seconds, cancel);
        // Retire any held preview before issuing the final seek.
        drop(self.timer);
        let cancel = cancel || !seconds.is_finite();
        if self.previewed.is_some() {
            Some(seek::Request::AfterPreview {
                origin: self.origin,
                to: if cancel { self.origin } else { seconds },
                resume: self.resume,
            })
        } else {
            // An audio drag or a drag before load never moved the decoder.
            (!cancel).then_some(seek::Request::Direct(seconds))
        }
    }
}

fn preview(seconds: f64, start: bool) {
    if !seconds.is_finite() {
        return;
    }
    let mut failure = None;
    NOW.with(|slot| {
        let mut now = slot.borrow_mut();
        let Some(p) = now.as_mut() else { return };
        if p.state.failed.is_some() || (p.video.is_none() && p.ticker.is_none() && !p.web_video()) {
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
        let drag = p.drag.get_or_insert_with(|| Drag {
            origin: p.state.position,
            ..Default::default()
        });
        #[cfg(feature = "e2e")]
        crate::e2e::scrub_timing::input(seconds, start);
        if p.kind == Kind::Video
            && let Some(player) = &p.video
            && drag.ready(&p.state, &p.seek)
        {
            if !drag.previewed()
                && !p.seek.check_pause(&p.state, drag.origin, |id| {
                    seek::queue_pause(player, p.generation, id)
                })
            {
                failure = Some(seek::pause_failed(p));
                return;
            }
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
    if let Some((generation, state)) = failure {
        super::take_state(generation, state);
    }
}

pub(super) fn toggle_during_drag() -> bool {
    NOW.with_borrow_mut(|now| {
        let Some(p) = now.as_mut() else { return false };
        if let Some(drag) = p.drag.as_mut().filter(|d| d.previewed.is_some()) {
            drag.resume = Some(!drag.resume.unwrap_or(false));
            return true;
        }
        if p.seek.toggle() {
            return true;
        }
        // The normal toggle still goes to mpv before the first preview.
        // Its property change may arrive after the next motion.
        if p.kind == Kind::Video && let Some(drag) = &mut p.drag {
            drag.resume = Some(p.state.paused || p.state.ended);
        }
        false
    })
}

fn next_rate(current: f64) -> f64 {
    RATES
        .into_iter()
        .find(|rate| *rate > current)
        .unwrap_or(RATES[0])
}

pub(super) fn cycle_rate() -> bool {
    set_rate(None)
}

pub(super) fn set_rate(requested: Option<f64>) -> bool {
    let rate = NOW.with(|slot| {
        let mut now = slot.borrow_mut();
        let p = now.as_mut()?;
        if p.state.failed.is_some() || (p.video.is_none() && p.ticker.is_none() && !p.web_video()) {
            return None;
        }
        p.rate = requested.unwrap_or_else(|| next_rate(p.rate));
        if let Some(player) = &p.video {
            player.set_speed(p.rate);
        } else if p.ticker.is_some() {
            crate::platform::audio::with(|audio| audio.set_media_rate(&p.artifact, p.rate));
        }
        #[cfg(feature = "embedded-webview")]
        if let Some(web) = &p.web {
            web.script(&format!("playback.rate({})", p.rate));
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
impl Drag {
    // Two moves in one frame after a press on the still-loading timeline.
    // Drive the same leading and held decisions without a real timer.
    pub(super) fn held_after_load(origin: f64, paused: Option<bool>, seek: &seek::Intent) -> Self {
        let mut drag = Self {
            origin,
            ..Default::default()
        };
        let mut state = mpv::State {
            position: origin,
            paused: true,
            ..Default::default()
        };
        assert!(!drag.ready(&state, seek));
        state.loaded = true;
        state.paused = paused.unwrap_or(true);
        state.pause_observed = paused.is_some();
        if !state.paused {
            state.position += 1.0;
        }
        let now = Instant::now();
        assert!(drag.ready(&state, seek));
        assert!(drag.due(now, 12.0));
        assert!(drag.ready(&state, seek));
        assert!(!drag.due(now, 84.0));
        assert_eq!(drag.held(now + PREVIEW_FRAME, || Ok(true)), Held::Preview(84.0));
        assert_eq!(drag.held(now + PREVIEW_FRAME * 2, || panic!()), Held::Idle);
        drag
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_without_a_video_preview_only_seeks_on_release() {
        assert!(Drag::default().finish(12.0, true).is_none());
        assert!(Drag::default().finish(f64::NAN, false).is_none());
        assert!(matches!(
            Drag::default().finish(12.0, false),
            Some(seek::Request::Direct(to)) if to == 12.0
        ));
    }

    #[test]
    fn autoplay_first_observed_during_a_hold_pauses_once_and_respects_a_toggle() {
        for choice in [None, Some(false), Some(true)] {
            let mut seek = seek::Intent::default();
            let mut drag = Drag::held_after_load(20.0, None, &seek);
            drag.resume = choice;
            let mut playing = mpv::State {
                loaded: true,
                pause_observed: true,
                position: 84.0,
                ..Default::default()
            };
            let mut pauses = 0;
            for _ in 0..2 {
                assert!(seek.check_pause(&playing, drag.origin, |_| {
                    pauses += 1;
                    Some(slint::Timer::default())
                }));
                drag.update(&mut playing);
            }
            assert_eq!(pauses, 1);
            assert_eq!(playing.position, 20.0);
            assert_eq!(drag.resume, Some(choice.unwrap_or(true)));
        }
    }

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
