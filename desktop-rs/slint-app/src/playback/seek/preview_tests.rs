//! Exercise the drag, command replies and checkpoint writer with explicit
//! decoder samples. No wall-clock waits or live player are needed.

use super::*;
use crate::playback::{checkpoints, controls, saved_position, take_state};
use clarp_core::video_checkpoint::VideoCheckpointStore;

fn sample(position: f64, seek_reply: u64) -> mpv::State {
    mpv::State {
        position,
        seek_reply,
        loaded: true,
        paused: true,
        duration: 90.0,
        speed: 1.5,
        ..Default::default()
    }
}

fn player(generation: u64) -> Playing {
    Playing {
        card: None,
        artifact: "clip".into(),
        session: String::new(),
        kind: Kind::Video,
        path: String::new(),
        length: 90.0,
        video: None,
        state: sample(20.0, 0),
        drag: None,
        seek: Intent::default(),
        waveform: Default::default(),
        rate: 1.5,
        last_persisted_pos: 20.0,
        generation,
        ticker: None,
        was_fullscreen: false,
    }
}

fn hold(p: &mut Playing, paused: bool) {
    let origin = p.state.position;
    p.drag = Some(controls::Drag::held_after_load(origin, paused, &p.seek));
    let mut frame = sample(84.0, p.state.seek_reply);
    assert!(!update(p, &mut frame));
    assert!(!may_record(p, &frame));
    assert_eq!(frame.position, origin);
    p.state = frame;
}

fn toggle(p: Playing) -> Playing {
    NOW.with_borrow_mut(|now| assert!(now.replace(p).is_none()));
    assert!(controls::toggle_during_drag());
    NOW.with_borrow_mut(|now| now.take().unwrap())
}

fn finish_hold(p: &mut Playing, cancel: bool, send: impl FnMut(u64, f64) -> bool) {
    let request = p.drag.take().unwrap().finish(65.0, cancel).unwrap();
    assert!(p.seek.request(&mut p.state, request, p.length, send));
    assert!(!may_record(p, &p.state));
}

fn reopen(p: &Playing, expected: f64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("resume.json");
    checkpoints::prime(VideoCheckpointStore::load_or_create(path.clone()));
    save_video(p);
    assert_eq!(saved_position(&p.artifact), Some(expected));
    checkpoints::drain();
    let reloaded = VideoCheckpointStore::load_or_create(path);
    assert_eq!(reloaded.resume_position(&p.artifact), Some(expected));
}

#[test]
fn delayed_load_holds_playback_until_the_confirmed_release_or_cancel() {
    for paused in [true, false] {
        for cancel in [true, false] {
            for (during, pending) in [(false, false), (true, false), (false, true), (true, true)] {
                let mut p = player(1);
                hold(&mut p, paused);
                if during {
                    p = toggle(p);
                }
                let to = if cancel { 20.0 } else { 65.0 };
                let mut sent = Vec::new();
                finish_hold(&mut p, cancel, |id, target| {
                    sent.push((id, target));
                    true
                });
                assert_eq!(sent, [(1, to)]);
                if pending {
                    p = toggle(p);
                }
                for mut late in [
                    sample(to, 0),
                    sample(84.0, 1),
                    mpv::State {
                        paused: false,
                        ..sample(to, 1)
                    },
                ] {
                    assert!(!p.seek.reconcile(&mut late, |_, _| panic!(), || panic!()));
                    assert_eq!(late.position, to);
                }
                let mut resumes = 0;
                let mut settled = sample(to, 1);
                assert!(p.seek.reconcile(&mut settled, |_, _| panic!(), || resumes += 1));
                assert_eq!(resumes, usize::from(!paused ^ during ^ pending));
                assert!(may_record(&p, &settled));
                assert_eq!((p.rate, settled.speed), (1.5, 1.5));
                assert!(!p.seek.reconcile(&mut settled, |_, _| panic!(), || panic!()));
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Refusal {
    Queue,
    Reply,
}

fn rejected(cancel: bool, refusal: Refusal, accept_return: bool) -> Playing {
    let mut p = player(1);
    // The drag starts on 40, an older exact selection still in flight.
    // Neither the pre-selection checkpoint (20) nor the held picture (84)
    // is the origin of this drag.
    assert!(p.seek.request(&mut p.state, Request::Direct(40.0), p.length, |_, _| true));
    hold(&mut p, false);
    let mut sent = Vec::new();
    let mut send = |id, to| {
        sent.push((id, to));
        match id {
            2 => matches!(refusal, Refusal::Reply),
            3 => accept_return,
            _ => panic!("unexpected additional seek"),
        }
    };
    finish_hold(&mut p, cancel, &mut send);
    let target = if cancel { 40.0 } else { 65.0 };
    if matches!(refusal, Refusal::Reply) {
        assert_eq!(p.state.position, target);
        let mut reply = mpv::State {
            seek_rejected: true,
            ended: true,
            ..sample(90.0, 2)
        };
        assert!(!p.seek.reconcile(&mut reply, send, || panic!()));
        p.state = reply;
    }
    assert_eq!(sent, [(2, target), (3, 40.0)]);
    assert_eq!(p.state.position, 40.0);
    assert!(!p.state.ended);
    assert!(!may_record(&p, &p.state));
    p
}

fn late_frames(p: &mut Playing, failed: bool) {
    for mut late in [
        sample(40.0, 1),
        sample(84.0, 2),
        mpv::State {
            seek_rejected: true,
            ended: true,
            ..sample(90.0, 2)
        },
        sample(40.0, 3),
        mpv::State {
            ended: true,
            ..sample(90.0, 3)
        },
        mpv::State {
            seeking: true,
            restarted_seek: 3,
            ..sample(40.0, 3)
        },
    ] {
        assert!(!p.seek.reconcile(&mut late, |_, _| panic!(), || panic!()));
        assert_eq!(late.position, 40.0);
        assert_eq!(late.failed.is_some(), failed);
        assert!(!late.ended && !may_record(p, &late));
        p.state = late;
    }
}

#[test]
fn a_rejected_final_seek_returns_once_to_the_pending_origin_without_resuming() {
    for cancel in [false, true] {
        for mode in [Refusal::Queue, Refusal::Reply] {
            let mut p = rejected(cancel, mode, true);
            late_frames(&mut p, false);
            reopen(&p, 40.0);
            let mut restored = mpv::State {
                restarted_seek: 3,
                ..sample(40.0, 3)
            };
            assert!(p.seek.reconcile(&mut restored, |_, _| panic!(), || panic!()));
            assert!(may_record(&p, &restored));
            assert!(!p.seek.toggle());
        }
    }
}

#[test]
fn a_rejected_return_stays_failed_through_late_positions_eof_and_reopen() {
    for cancel in [false, true] {
        for mode in [Refusal::Queue, Refusal::Reply] {
            for queued in [true, false] {
                let mut p = rejected(cancel, mode, queued);
                if queued {
                    let mut reply = mpv::State {
                        seek_rejected: true,
                        ..sample(84.0, 3)
                    };
                    assert!(!p.seek.reconcile(&mut reply, |_, _| panic!(), || panic!()));
                    p.state = reply;
                }
                assert!(p.state.failed.is_some());
                p = toggle(p);
                late_frames(&mut p, true);
                reopen(&p, 40.0);
            }
        }
    }
}

#[test]
fn only_an_explicit_play_during_recovery_can_resume_the_restored_position() {
    let mut p = player(1);
    hold(&mut p, true);
    p = toggle(p);
    let mut commands = Vec::new();
    finish_hold(&mut p, false, |id, to| {
        commands.push((id, to));
        id == 2
    });
    assert_eq!(commands, [(1, 65.0), (2, 20.0)]);
    assert_eq!(p.seek.resume(), Some(false));
    p = toggle(p);
    let mut waiting = sample(20.0, 2);
    assert!(!p.seek.reconcile(&mut waiting, |_, _| panic!(), || panic!()));
    let mut restored = mpv::State {
        restarted_seek: 2,
        ..sample(20.0, 2)
    };
    let mut resumed = false;
    assert!(p.seek.reconcile(&mut restored, |_, _| panic!(), || resumed = true));
    assert!(resumed);
}

#[test]
fn a_confirmed_end_does_not_restart_a_moving_clip() {
    let mut p = player(1);
    hold(&mut p, false);
    let request = p.drag.take().unwrap().finish(95.0, false).unwrap();
    assert!(p.seek.request(&mut p.state, request, p.length, |id, to| {
        assert_eq!((id, to), (1, 90.0));
        true
    }));
    let mut end = mpv::State {
        ended: true,
        paused: false,
        ..sample(90.0, 1)
    };
    assert!(p.seek.reconcile(&mut end, |_, _| panic!(), || panic!()));
    assert!(end.ended && may_record(&p, &end));
}

#[test]
fn a_new_drag_or_keyboard_seek_inherits_the_pending_play_choice() {
    let mut p = player(1);
    hold(&mut p, false);
    finish_hold(&mut p, false, |id, to| (id, to) == (1, 65.0));
    assert!(p.seek.request(&mut p.state, Request::Direct(70.0), p.length, |_, _| true));
    assert_eq!(p.seek.resume(), Some(true));
    hold(&mut p, true);
    finish_hold(&mut p, true, |id, to| (id, to) == (3, 70.0));
    let mut late = mpv::State {
        seek_rejected: true,
        ..sample(70.0, 2)
    };
    assert!(!p.seek.reconcile(&mut late, |_, _| panic!(), || panic!()));
    let mut resumed = false;
    assert!(p.seek.reconcile(&mut sample(70.0, 3), |_, _| panic!(), || resumed = true));
    assert!(resumed);
}

#[test]
fn replacement_ignores_a_late_reply_with_the_same_ticket() {
    let mut replacement = player(2);
    hold(&mut replacement, true);
    finish_hold(&mut replacement, false, |id, _| id == 1);
    NOW.with_borrow_mut(|now| assert!(now.replace(replacement).is_none()));
    take_state(
        1,
        mpv::State {
            ended: true,
            seek_rejected: true,
            ..sample(90.0, 1)
        },
    );
    take_state(1, sample(65.0, 1));
    finish(84.0, true);
    let replacement = NOW.with_borrow_mut(|now| now.take().unwrap());
    assert_eq!(replacement.state, sample(65.0, 0));
    assert_eq!(replacement.seek.resume(), Some(false));
    assert_eq!(replacement.seek.pending.unwrap().id, 1);
}
