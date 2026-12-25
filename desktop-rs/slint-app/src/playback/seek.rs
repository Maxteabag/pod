//! A preview and an exact seek belong to the same mounted decoder. Only
//! the requested seek's reply and a settled playhead can end its authority.

use super::{
    Kind, NOW, PlaybackBridge, Playing, audio_position, controls::Drag, floating, follow_audio, mpv, now_ms,
    platform, with_checkpoints,
};
use slint::ComponentHandle;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum Request {
    Direct(f64),
    AfterPreview { origin: f64, to: f64, resume: Option<bool> },
}

impl Request {
    fn target(self, length: f64) -> f64 {
        match self {
            Self::Direct(to) | Self::AfterPreview { to, .. } => clamp_position(to, length),
        }
    }
}

fn clamp_position(to: f64, length: f64) -> f64 {
    if length > 0.0 {
        to.clamp(0.0, length)
    } else {
        to.max(0.0)
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Deferred,
    Direct,
    AfterPreview { resume: Option<bool> },
    Restoring { resume: Option<bool> },
    Failed,
}

#[derive(Clone, Copy)]
struct Target {
    id: u64,
    to: f64,
    previous: f64,
    phase: Phase,
}

// Keep the first origin through superseding gestures until the pause
// is approved. Dropping the pending pause cancels its deadline.
struct Pause {
    // Zero waits for the first real pause observation. Never write a
    // pause over an unknown startup choice before mpv reports it.
    id: u64,
    origin: f64,
    _timer: slint::Timer,
}

#[derive(Default)]
pub(super) struct Intent {
    serial: u64,
    pending: Option<Target>,
    pause: Option<Pause>,
}

impl Intent {
    fn ticket(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.serial
    }

    /// The position shown is one asked for, not yet the decoder's.
    pub(super) fn moving(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn resume(&self) -> Option<bool> {
        match self.pending?.phase {
            Phase::AfterPreview { resume } | Phase::Restoring { resume } => resume,
            _ => None,
        }
    }

    pub(super) fn toggle(&mut self) -> bool {
        let Some(pending) = &mut self.pending else {
            return false;
        };
        match &mut pending.phase {
            Phase::AfterPreview { resume } | Phase::Restoring { resume } => {
                *resume = Some(!resume.unwrap_or(false));
                true
            }
            Phase::Failed => true,
            _ => false,
        }
    }

    fn holds_playback(&self) -> bool {
        self.pending.is_some_and(|p| {
            matches!(p.phase, Phase::AfterPreview { .. } | Phase::Restoring { .. })
        })
    }

    pub(super) fn check_pause(
        &mut self,
        state: &mpv::State,
        origin: f64,
        queue: impl FnOnce(u64) -> Option<slint::Timer>,
    ) -> bool {
        let origin = match &self.pause {
            // The property notification and set reply can arrive in either order.
            Some(p) if p.id != 0 && state.pause_reply != p.id => return true,
            Some(p) if p.id != 0 && state.pause_rejected => {
                eprintln!("clarp-slint video: preview pause {} rejected by decoder", p.id);
                return false;
            }
            Some(_) if !state.pause_observed => return true,
            Some(_) if state.paused => {
                self.pause = None;
                return true;
            }
            Some(p) if p.id != 0 => return true,
            Some(p) => p.origin, // First observation was autoplay. Pause it now.
            None => origin,
        };
        if state.loaded && (!state.paused || !state.pause_observed)
            && !state.ended && state.failed.is_none()
        {
            let id = if state.paused { 0 } else { self.ticket() };
            let Some(timer) = queue(id) else { return false };
            self.pause = Some(Pause { id, origin, _timer: timer });
        }
        true
    }

    fn failed(&self) -> bool {
        self.pending.is_some_and(|p| matches!(p.phase, Phase::Failed))
    }

    fn request(
        &mut self,
        state: &mut mpv::State,
        request: Request,
        length: f64,
        mut send: impl FnMut(u64, f64) -> bool,
    ) -> bool {
        let id = self.ticket();
        let to = request.target(length);
        let (previous, phase) = match request {
            Request::Direct(_) => {
                // A keyboard seek may supersede the final seek while the
                // decoder is still paused on behalf of a drag.
                let phase = if !state.loaded {
                    Phase::Deferred
                } else if self.holds_playback() {
                    Phase::AfterPreview { resume: self.resume() }
                } else {
                    Phase::Direct
                };
                (self.pending.map_or(state.position, |p| p.previous), phase)
            }
            // Even a queue refusal supersedes the old ticket. The preview
            // moved the decoder after that command, possibly to EOF.
            Request::AfterPreview { origin, resume, .. } => {
                (clamp_position(origin, length), Phase::AfterPreview { resume })
            }
        };
        let pending = Target {
            id,
            to,
            previous,
            phase,
        };
        if state.loaded && !send(id, to) {
            if matches!(request, Request::Direct(_)) {
                return false;
            }
            self.reject(pending, state, send);
        } else {
            self.pending = Some(pending);
            state.position = to;
            state.ended = false;
        }
        true
    }

    fn reject(
        &mut self,
        mut pending: Target,
        state: &mut mpv::State,
        send: impl FnOnce(u64, f64) -> bool,
    ) {
        state.ended = false;
        state.position = pending.previous;
        pending.to = pending.previous;
        // One exact return to the drag origin, with a fresh ticket. A
        // failed gesture never carries an automatic resume into recovery.
        if matches!(pending.phase, Phase::AfterPreview { .. }) && state.failed.is_none() {
            pending.id = self.ticket();
            if send(pending.id, pending.to) {
                pending.phase = Phase::Restoring { resume: Some(false) };
                self.pending = Some(pending);
                return;
            }
        } else if matches!(pending.phase, Phase::Direct | Phase::Deferred) {
            self.pending = None;
            return;
        }
        // Keep the origin authoritative through every late position and
        // EOF, including close. Reopening gives the item a new player.
        self.fail(pending.previous, state);
    }

    fn fail(&mut self, origin: f64, state: &mut mpv::State) {
        state.position = origin;
        state.ended = false;
        self.pending = Some(Target { id: self.serial, previous: origin, to: origin, phase: Phase::Failed });
        state.failed.get_or_insert_with(|| {
            // i18n: video player error: the video could not be played
            clarp_core::tr!("Couldn't play this video")
        });
    }

    fn reconcile(
        &mut self,
        state: &mut mpv::State,
        mut send: impl FnMut(u64, f64) -> bool,
        resume: impl FnOnce(),
    ) -> bool {
        let Some(mut pending) = self.pending else {
            return false;
        };
        if state.duration > 0.0 {
            pending.to = pending.to.min(state.duration);
        }
        let rejected = match pending.phase {
            Phase::Deferred if state.loaded && state.failed.is_none() => {
                pending.phase = Phase::Direct;
                !send(pending.id, pending.to)
            }
            Phase::Failed => true,
            _ => state.seek_reply == pending.id && state.seek_rejected,
        };
        if rejected {
            self.reject(pending, state, send);
            return false;
        }
        let at_end = state.duration > 0.0 && pending.to >= state.duration - 0.05;
        let near = (state.position - pending.to).abs() < 0.25;
        // A release reply can still carry the last preview position. A
        // nearby sample alone is insufficient, since the periodic writer
        // deliberately coalesces movements of less than a quarter second.
        let after_preview = matches!(pending.phase, Phase::AfterPreview { .. });
        let preview_confirmed = !after_preview || state.ended || state.restarted_seek == pending.id
            || (state.position - pending.to).abs() < 0.001;
        // A playing decoder can advance after it restarts before the next
        // time-pos event. A paused preview cannot satisfy that condition.
        let resumed = state.restarted_seek == pending.id
            && !state.paused
            && state.position >= pending.to
            && state.position - pending.to <= 1.0;
        // The return command's reply can still carry the pre-preview
        // position. Wait for its restart before trusting that sample.
        let restoring = matches!(pending.phase, Phase::Restoring { .. });
        // FILE_LOADED can precede the first unpaused sample even when
        // the pointer has already been released. Explicit choices win.
        if let Phase::AfterPreview { resume } = &mut pending.phase
            && (state.pause_observed || !state.paused) && !state.ended
        {
            resume.get_or_insert(!state.paused);
        }
        if state.loaded
            && !state.seeking
            && state.failed.is_none()
            && state.seek_reply == pending.id
            && self.pause.is_none()
            && preview_confirmed
            && (!self.holds_playback() || (state.pause_observed && state.paused) || state.ended)
            && (!restoring || state.ended || state.restarted_seek == pending.id)
            && if state.ended { at_end } else { near || resumed }
        {
            if after_preview && state.paused && !state.ended {
                // A paused exact seek may land between output pictures.
                // Preserve the selection, including its fractional offset.
                state.position = pending.to;
            }
            if self.resume() == Some(true) && !state.ended {
                resume();
            }
            self.pending = None;
            return true;
        }
        self.pending = Some(pending);
        state.ended = false;
        state.position = pending.to;
        false
    }

    fn apply(
        &mut self,
        mut drag: Option<&mut Drag>,
        state: &mut mpv::State,
        pause: impl FnOnce(u64) -> Option<slint::Timer>,
        send: impl FnMut(u64, f64) -> bool,
        resume: impl FnOnce(),
    ) -> Result<bool, ()> {
        if let Some(drag) = drag.as_deref_mut() && drag.previewed() {
            if !self.check_pause(state, drag.origin, pause) {
                return Err(());
            }
            drag.update(state);
            return Ok(false);
        }
        // A press without a preview owns only the thumb. FILE_LOADED
        // may be the last chance to dispatch a deferred keyboard seek.
        let Some(pending) = self.pending else { return Ok(false) };
        if (self.holds_playback() || self.failed())
            && !self.check_pause(state, pending.previous, pause)
        {
            return Err(());
        }
        let settled = self.reconcile(state, send, resume);
        if !settled && self.pending.is_none() && let Some(drag) = drag {
            // A refused keyboard selection is no longer the drag origin.
            drag.origin = state.position;
        }
        Ok(settled)
    }
}

pub(super) fn queue_pause(player: &mpv::Player, generation: u64, id: u64) -> Option<slint::Timer> {
    if id != 0 && !player.pause_for_preview(id) {
        eprintln!("clarp-slint video: preview pause {id} refused by queue");
        return None;
    }
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, Duration::from_secs(5), move || {
        pause_timeout(generation, id);
    });
    Some(timer)
}

fn pause_timeout(generation: u64, id: u64) {
    let failure = NOW.with_borrow_mut(|slot| {
        let p = slot.as_mut()?;
        if p.generation != generation || p.seek.pause.as_ref()?.id != id {
            return None;
        }
        eprintln!(
            "clarp-slint video: preview pause {id} timed out (reply {}, observed {}, paused {})",
            p.state.pause_reply, p.state.pause_observed, p.state.paused
        );
        Some(pause_failed(p))
    });
    if let Some((generation, state)) = failure {
        super::take_state(generation, state);
    }
}

// A failed pause can leave sound running on a preview. Retire this
// decoder and fence already queued updates until the item is reopened.
pub(super) fn pause_failed(p: &mut Playing) -> (u64, mpv::State) {
    let origin = p.seek.pause.take().map(|pause| pause.origin)
        .or_else(|| p.drag.as_ref().map(|d| d.origin))
        .or_else(|| p.seek.pending.map(|s| s.previous))
        .unwrap_or(p.state.position);
    p.drag = None;
    p.video = None;
    p.seek.fail(origin, &mut p.state);
    (p.generation, p.state.clone())
}

pub(super) fn update(playing: &mut Playing, state: &mut mpv::State) -> bool {
    if playing.seek.failed() && playing.video.is_none() {
        *state = playing.state.clone();
        return false;
    }
    if playing.kind == Kind::Audio && let Some(drag) = &mut playing.drag {
        drag.update(state);
        return false;
    }
    let player = playing.video.as_ref();
    let generation = playing.generation;
    match playing.seek.apply(
        playing.drag.as_mut(),
        state,
        |id| queue_pause(player?, generation, id),
        |ticket, target| player.is_some_and(|p| p.commit_seek(target, ticket)),
        || {
            if let Some(p) = player {
                p.set_paused(false);
            }
        },
    ) {
        Ok(settled) => settled,
        Err(()) => {
            *state = pause_failed(playing).1;
            false
        }
    }
}

pub(super) fn save(playing: &Playing) {
    if playing.kind == Kind::Video && (playing.video.is_some() || playing.web_video() || playing.seek.failed()) {
        save_video(playing);
    }
}

fn save_video(playing: &Playing) {
    if !playing.state.loaded || (playing.state.failed.is_some() && !playing.seek.failed()) {
        return;
    }
    let length = if playing.state.duration > 0.0 {
        playing.state.duration
    } else {
        playing.length
    };
    let position = playing.seek.pause.as_ref().map(|pause| pause.origin)
        .or_else(|| playing.drag.as_ref().map(|d| d.origin))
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
    if seconds.is_finite() {
        #[cfg(feature = "embedded-webview")]
        if super::video_web::script(&format!("playback.seek({})", seconds.max(0.0))) {
            return;
        }
        dispatch(|_| Some(Request::Direct(seconds)));
    }
}

pub(super) fn finish(seconds: f64, cancel: bool) {
    dispatch(|p| p.drag.take()?.finish(seconds, cancel));
}

fn dispatch(select: impl FnOnce(&mut Playing) -> Option<Request>) {
    enum Display {
        Position(f64),
        Failed(u64, mpv::State),
        Audio,
    }

    let display = NOW.with(|now| {
        let mut now = now.borrow_mut();
        let p = now.as_mut()?;
        let request = select(p)?;
        if p.state.failed.is_some() || p.drag.is_some() {
            return None;
        }
        let length = if p.state.duration > 0.0 {
            p.state.duration
        } else {
            p.length
        };
        if let Some(player) = &p.video {
            let changed = p.seek.request(&mut p.state, request, length, |id, target| {
                player.commit_seek(target, id)
            });
            if changed {
                return Some(if p.state.failed.is_some() {
                    Display::Failed(p.generation, p.state.clone())
                } else {
                    Display::Position(p.state.position)
                });
            }
        } else if p.ticker.is_some()
            && let Ok(target) = Duration::try_from_secs_f64(request.target(length))
        {
            platform::audio::with(|audio| audio.seek_media_to(&p.artifact, target));
            return Some(Display::Audio);
        }
        None
    });
    match display {
        // A refused queue may never deliver another decoder update.
        Some(Display::Failed(generation, state)) => super::take_state(generation, state),
        Some(Display::Position(position)) => {
            if let Some(window) = crate::window() {
                let b = window.global::<PlaybackBridge>();
                b.set_position(position as f32);
                floating::state(&b);
            }
        }
        Some(Display::Audio) => follow_audio(),
        None => {}
    }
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
mod preview_tests;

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
        let mut at = state(20.0, 0);
        assert!(intent.request(&mut at, Request::Direct(40.0), 90.0, |_, _| true));
        assert!(intent.request(&mut at, Request::Direct(42.0), 90.0, |_, _| true));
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
            assert!(!intent.reconcile(&mut old, |_, _| panic!(), || panic!()));
            assert_eq!(old.position, 42.0);
            assert!(!old.ended);
            assert_eq!(intent.pending.unwrap().to, 42.0);
        }
        assert!(intent.reconcile(&mut state(42.02, 2), |_, _| panic!(), || panic!()));
        assert!(intent.pending.is_none());
    }

    #[test]
    fn deferred_early_seeks_are_issued_once_and_rejections_restore_the_origin() {
        let mut intent = Intent::default();
        let mut early = mpv::State {
            position: 20.0,
            ..Default::default()
        };
        assert!(intent.request(&mut early, Request::Direct(42.0), 90.0, |_, _| panic!()));
        let mut ready = state(0.0, 0);
        assert!(!intent.reconcile(&mut ready, |id, to| (id, to) == (1, 42.0), || panic!()));
        assert_eq!(ready.position, 42.0);
        let mut rejected = mpv::State {
            seek_rejected: true,
            ..state(60.0, 1)
        };
        assert!(!intent.reconcile(&mut rejected, |_, _| panic!(), || panic!()));
        assert_eq!(rejected.position, 20.0);
        assert!(intent.pending.is_none());
        assert!(!intent.request(&mut rejected, Request::Direct(10.0), 90.0, |_, _| false));
        assert!(intent.pending.is_none());
    }
}
