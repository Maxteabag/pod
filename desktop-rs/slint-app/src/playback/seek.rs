//! A preview and an exact seek belong to the same mounted decoder. Only
//! the requested seek's reply and a settled playhead can end its authority.

use super::{
    Kind, NOW, PlaybackBridge, Playing, audio_position, floating, follow_audio, mpv, now_ms,
    platform, with_checkpoints,
};
use slint::ComponentHandle;
use std::time::Duration;

#[derive(Clone, Copy)]
struct Target {
    id: u64,
    to: f64,
    previous: f64,
    submitted: bool,
}

#[derive(Default)]
pub(super) struct Intent {
    serial: u64,
    pending: Option<Target>,
}

impl Intent {
    fn request(
        &mut self,
        from: f64,
        to: f64,
        ready: bool,
        send: impl FnOnce(u64, f64) -> bool,
    ) -> bool {
        self.serial = self.serial.wrapping_add(1).max(1);
        if ready && !send(self.serial, to) {
            return false;
        }
        self.pending = Some(Target {
            id: self.serial,
            to,
            previous: self.pending.map_or(from, |prior| prior.previous),
            submitted: ready,
        });
        true
    }

    fn reconcile(&mut self, state: &mut mpv::State, send: impl FnOnce(u64, f64) -> bool) -> bool {
        let Some(pending) = &mut self.pending else {
            return false;
        };
        if state.duration > 0.0 {
            pending.to = pending.to.min(state.duration);
        }
        let rejected = if !pending.submitted && state.loaded && state.failed.is_none() {
            pending.submitted = send(pending.id, pending.to);
            !pending.submitted
        } else {
            state.seek_reply == pending.id && state.seek_rejected
        };
        if rejected {
            state.ended = false;
            state.position = pending.previous;
            self.pending = None;
            return false;
        }
        let at_end = state.duration > 0.0 && pending.to >= state.duration - 0.05;
        let near = (state.position - pending.to).abs() < 0.25;
        // A playing decoder can advance after it restarts before the next
        // time-pos event. A paused preview cannot satisfy that condition.
        let resumed = state.restarted_seek == pending.id
            && !state.paused
            && state.position >= pending.to
            && state.position - pending.to <= 1.0;
        if state.loaded
            && !state.seeking
            && state.failed.is_none()
            && state.seek_reply == pending.id
            && if state.ended { at_end } else { near || resumed }
        {
            self.pending = None;
            return true;
        }
        state.ended = false;
        state.position = pending.to;
        false
    }
}

pub(super) fn update(playing: &mut Playing, state: &mut mpv::State) -> bool {
    if let Some(drag) = &playing.drag {
        state.position = drag.origin;
        state.ended = false;
        return false;
    }
    let Some(player) = &playing.video else {
        return false;
    };
    playing
        .seek
        .reconcile(state, |ticket, target| player.commit_seek(target, ticket))
}

pub(super) fn save(playing: &Playing) {
    if playing.kind != Kind::Video
        || playing.video.is_none()
        || !playing.state.loaded
        || playing.state.failed.is_some()
    {
        return;
    }
    let length = if playing.state.duration > 0.0 {
        playing.state.duration
    } else {
        playing.length
    };
    let position = playing
        .drag
        .as_ref()
        .map(|d| d.origin)
        .or_else(|| playing.seek.pending.map(|s| s.to));
    with_checkpoints(|store| {
        let changed = if playing.state.ended && position.is_none() {
            store.clear(&playing.artifact)
        } else {
            store.record(
                &playing.artifact,
                position.unwrap_or(playing.state.position),
                length,
                now_ms(),
            )
        };
        if changed {
            store.persist();
        }
    });
}

pub(super) fn may_record(playing: &Playing, state: &mpv::State) -> bool {
    playing.kind == Kind::Video
        && state.loaded
        && state.failed.is_none()
        && !state.seeking
        && playing.drag.is_none()
        && playing.seek.pending.is_none()
}

pub fn seek_to(seconds: f64) {
    if !seconds.is_finite() {
        return;
    }
    let display = NOW.with(|now| {
        let mut now = now.borrow_mut();
        let p = now.as_mut()?;
        if p.state.failed.is_some() || p.drag.is_some() {
            return None;
        }
        let length = if p.state.duration > 0.0 {
            p.state.duration
        } else {
            p.length
        };
        let to = if length > 0.0 {
            seconds.clamp(0.0, length)
        } else {
            seconds.max(0.0)
        };
        if let Some(player) = &p.video {
            let accepted = p
                .seek
                .request(p.state.position, to, p.state.loaded, |id, target| {
                    player.commit_seek(target, id)
                });
            if accepted {
                p.state.position = to;
                p.state.ended = false;
                return Some(to);
            }
        } else if p.ticker.is_some()
            && let Ok(target) = Duration::try_from_secs_f64(to)
        {
            platform::audio::with(|audio| audio.seek_media_to(&p.artifact, target));
        }
        None
    });
    if let Some(to) = display
        && let Some(window) = crate::window()
    {
        let b = window.global::<PlaybackBridge>();
        b.set_position(to as f32);
        floating::state(&b);
    }
    follow_audio();
}

pub fn seek_by(seconds: f64) {
    let at = NOW.with(|now| {
        now.borrow().as_ref().map(|p| {
            if p.ticker.is_some() {
                audio_position(&p.artifact).unwrap_or(0.0)
            } else {
                p.state.position
            }
        })
    });
    if let Some(at) = at {
        seek_to(at + seconds);
    }
}

#[cfg(feature = "e2e")]
pub fn settled() -> bool {
    NOW.with(|slot| {
        slot.borrow().as_ref().is_some_and(|p| {
            p.state.loaded
                && !p.state.seeking
                && p.drag.is_none()
                && p.seek.pending.is_none()
                && !p.state.seek_rejected
                && p.state.failed.is_none()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(at: f64, reply: u64) -> mpv::State {
        mpv::State {
            loaded: true,
            paused: true,
            duration: 90.0,
            position: at,
            seek_reply: reply,
            ..Default::default()
        }
    }

    #[test]
    fn only_the_current_reply_at_the_selected_position_ends_the_fence() {
        let mut intent = Intent::default();
        assert!(intent.request(20.0, 40.0, true, |_, _| true));
        assert!(intent.request(40.0, 42.0, true, |_, _| true));
        for mut old in [
            state(60.0, 0),
            state(42.0, 1),
            state(60.0, 2),
            mpv::State {
                ended: true,
                ..state(90.0, 2)
            },
            mpv::State {
                seeking: true,
                ..state(42.0, 2)
            },
        ] {
            assert!(!intent.reconcile(&mut old, |_, _| panic!()));
            assert_eq!(old.position, 42.0);
            assert!(!old.ended);
            assert_eq!(intent.pending.unwrap().to, 42.0);
        }
        assert!(intent.reconcile(&mut state(42.02, 2), |_, _| panic!()));
        assert!(intent.pending.is_none());
    }

    #[test]
    fn deferred_early_seeks_are_issued_once_and_rejections_restore_the_origin() {
        let mut intent = Intent::default();
        assert!(intent.request(20.0, 42.0, false, |_, _| panic!()));
        let mut ready = state(0.0, 0);
        assert!(!intent.reconcile(&mut ready, |id, to| (id, to) == (1, 42.0)));
        assert_eq!(ready.position, 42.0);
        let mut rejected = mpv::State {
            seek_rejected: true,
            ..state(60.0, 1)
        };
        assert!(!intent.reconcile(&mut rejected, |_, _| panic!()));
        assert_eq!(rejected.position, 20.0);
        assert!(intent.pending.is_none());
        assert!(!intent.request(20.0, 10.0, true, |_, _| false));
        assert!(intent.pending.is_none());
    }
}
