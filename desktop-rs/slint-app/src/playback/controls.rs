//! A drag owns only the player that admitted it. The UI tracks every motion
//! while the decoder gets at most one preview per frame. Only release seeks
//! exactly and records a resume position.

use std::time::{Duration, Instant};

use super::{Kind, NOW, PlaybackBridge, Playing, seek_to};
use slint::ComponentHandle;

const PREVIEW_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
const RATES: [f64; 4] = [1.0, 1.25, 1.5, 2.0];

pub(super) struct Drag {
    pub(super) origin: f64,
    resume: bool,
    previewed_at: Option<Instant>,
}

impl Drag {
    fn due(&mut self, now: Instant) -> bool {
        if self
            .previewed_at
            .is_some_and(|last| now.duration_since(last) < PREVIEW_FRAME)
        {
            return false;
        }
        self.previewed_at = Some(now);
        true
    }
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
                previewed_at: None,
            }
        });
        if let Some(player) = video
            && drag.due(Instant::now())
        {
            player.preview_at(seconds.clamp(0.0, duration));
        }
    });
}

fn finish(seconds: f64, cancel: bool) {
    let Some(drag) = NOW.with(|slot| slot.borrow_mut().as_mut()?.drag.take()) else {
        return;
    };
    if cancel || !seconds.is_finite() {
        // Neither an audio drag nor a drag on an unloaded item moved the decoder.
        if drag.previewed_at.is_some() {
            NOW.with(|slot| {
                if let Some(player) = slot.borrow().as_ref().and_then(|p| p.video.as_ref()) {
                    player.seek_to(drag.origin);
                }
            });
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
            .filter(|d| d.previewed_at.is_some())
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

pub(super) fn closing_position(p: &Playing) -> f64 {
    p.drag.as_ref().map_or(p.state.position, |d| d.origin)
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
            resume: false,
            previewed_at: None,
        };
        let now = Instant::now();
        assert!(drag.due(now));
        for i in 1..16 {
            assert!(!drag.due(now + Duration::from_millis(i)));
        }
        assert!(drag.due(now + PREVIEW_FRAME));
        assert_eq!(drag.origin, 2.0);
    }
}
