//! The floating window is another surface for the same player. No new
//! decoder, request, seek or audio session is created when moving it.

use std::cell::RefCell;

use clarp_core::chat_key::names_shared;
use slint::{CloseRequestResponse, ComponentHandle};

use super::{NOW, PlaybackBridge, card, client, current};
use crate::{AppWindow, FloatingPlayer, PublicationsBridge, publications_view};

thread_local! {
    static WINDOW: RefCell<Option<FloatingPlayer>> = const { RefCell::new(None) };
}

pub(super) fn window() -> Option<FloatingPlayer> {
    WINDOW.with(|slot| slot.borrow().as_ref().map(|w| w.clone_strong()))
}

pub(super) fn reveal() -> bool {
    let Some(pip) = window() else { return false };
    pip.window().set_minimized(false);
    true
}

pub(super) fn close() {
    #[cfg(feature = "embedded-webview")]
    super::video_web::detach_floating();
    let old = WINDOW.with(|slot| slot.borrow_mut().take());
    if let Some(old) = old {
        let _ = old.hide();
    }
}

fn sync_state(source: &PlaybackBridge<'_>, target: &PlaybackBridge<'_>) {
    target.set_playing(source.get_playing());
    target.set_preparing(source.get_preparing());
    target.set_position(source.get_position());
    target.set_duration(source.get_duration());
    target.set_rate(source.get_rate());
    target.set_has_rate(source.get_has_rate());
    target.set_has_volume(source.get_has_volume());
    target.set_volume(source.get_volume());
    target.set_muted(source.get_muted());
    target.set_message(source.get_message());
    target.set_web_video(source.get_web_video());
    target.set_has_system_player(source.get_has_system_player());
    target.set_opening_system_player(source.get_opening_system_player());
}

pub(super) fn state(source: &PlaybackBridge<'_>) {
    if let Some(pip) = window() {
        sync_state(source, &pip.global::<PlaybackBridge>());
    }
}

pub(super) fn frame(source: &PlaybackBridge<'_>) {
    if let Some(pip) = window() {
        let target = pip.global::<PlaybackBridge>();
        target.set_frame(source.get_frame());
        target.set_has_frame(source.get_has_frame());
    }
}

pub(super) fn waveform(source: &PlaybackBridge<'_>) {
    if let Some(pip) = window() {
        let target = pip.global::<PlaybackBridge>();
        target.set_waveform(source.get_waveform());
        target.set_has_waveform(source.get_has_waveform());
    }
}

pub(super) fn overlays(source: &PlaybackBridge<'_>) {
    if let Some(pip) = window() {
        let target = pip.global::<PlaybackBridge>();
        target.set_voice_recording(source.get_voice_recording());
        target.set_voice_transcribing(source.get_voice_transcribing());
        target.set_voice_label(source.get_voice_label());
        target.set_audio_queue_count(source.get_audio_queue_count());
        target.set_audio_queue_playing(source.get_audio_queue_playing());
        target.set_audio_queue_label(source.get_audio_queue_label());
        target.set_work_active(source.get_work_active());
        target.set_work_label(source.get_work_label());
        target.set_work_progress(source.get_work_progress());
    }
}

/// Only preference changes touch the window effect. Video frames and
/// clock updates continue to use the existing surface and decoder.
pub(crate) fn set_window_opacity(level: f32) {
    if let Some(pip) = window() {
        let was = pip.get_window_opacity();
        let next = crate::opacity::auxiliary(level);
        if next != was {
            pip.set_window_opacity(next);
            if (was < 1.) != (next < 1.) {
                crate::opacity::auxiliary_blur(pip.window(), next < 1.);
            }
        }
    }
}

#[cfg(feature = "e2e")]
pub(crate) fn level() -> Option<f32> {
    window().map(|pip| pip.get_window_opacity())
}

fn create(main: &AppWindow, generation: u64) -> Result<FloatingPlayer, slint::PlatformError> {
    let pip = FloatingPlayer::new()?;
    let opacity = crate::opacity::auxiliary(main.get_window_opacity());
    pip.set_window_opacity(opacity);
    let source = main.global::<PlaybackBridge>();
    let target = pip.global::<PlaybackBridge>();
    super::wire(&target);
    target.set_title(source.get_title());
    target.set_kind(source.get_kind());
    target.set_poster(source.get_poster());
    target.set_has_poster(source.get_has_poster());
    target.set_item_generation(source.get_item_generation());
    target.set_frame(source.get_frame());
    target.set_has_frame(source.get_has_frame());
    target.set_waveform(source.get_waveform());
    target.set_has_waveform(source.get_has_waveform());
    sync_state(&source, &target);
    let closing = pip.as_weak();
    pip.window().on_close_requested(move || {
        // Hiding and releasing the component must not re-enter its own
        // close handler. A replacement player owns a new generation.
        let closing = closing.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if current(generation)
                && let (Some(expected), Some(active)) = (closing.upgrade(), window())
                && std::ptr::eq(expected.window(), active.window())
            {
                super::close();
            }
        });
        CloseRequestResponse::HideWindow
    });
    pip.show()?;
    if opacity < 1. {
        crate::opacity::auxiliary_blur(pip.window(), true);
    }
    Ok(pip)
}

pub(super) fn toggle() -> bool {
    if window().is_some() {
        return restore();
    }
    let (Some(main), Some(app)) = (crate::window(), crate::app()) else {
        return false;
    };
    let Some(generation) = NOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|p| p.drag.is_none() && card::reusable(&app, p))
            .map(|p| p.generation)
    }) else {
        return false;
    };
    #[cfg(feature = "e2e")]
    let result = crate::headless::with_secondary(|| create(&main, generation));
    #[cfg(not(feature = "e2e"))]
    let result = create(&main, generation);
    let pip = match result {
        Ok(value) => value,
        Err(error) => {
            eprintln!("clarp-slint: cannot open the floating player: {error}");
            return false;
        }
    };
    if main.global::<PlaybackBridge>().get_fullscreen() {
        super::toggle_fullscreen();
    }
    WINDOW.with(|slot| *slot.borrow_mut() = Some(pip));
    overlays(&main.global::<PlaybackBridge>());
    main.global::<PublicationsBridge>().set_playing(false);
    if publications_view::is_open(&app) {
        crate::commands::close_overlay(&app, &main);
    }
    true
}

pub(super) fn toggle_fullscreen() -> bool {
    let Some(pip) = window() else { return false };
    let bridge = pip.global::<PlaybackBridge>();
    let full = !bridge.get_fullscreen();
    bridge.set_fullscreen(full);
    pip.window().set_fullscreen(full);
    true
}

pub(super) fn escape() -> bool {
    let Some(pip) = window() else { return false };
    if pip.global::<PlaybackBridge>().get_fullscreen() {
        toggle_fullscreen()
    } else if NOW.with_borrow(|now| {
        now.as_ref().and_then(|p| p.card.as_ref()).is_some_and(|c| c.surface == card::Surface::Floating)
    }) {
        super::close();
        true
    } else {
        restore()
    }
}

/// A closed viewer may still own cached playback ranges. Re-check it on
/// route changes, as well as when either player window is visible.
pub fn check_route(app: &crate::App) {
    if super::active() {
        card::reconcile_card(app);
    } else if !client::current(app) {
        client::retire();
    }
}

pub fn restore_if_same(session: &str, key: &str, path: &str, kind: super::Kind) -> bool {
    let Some(app) = crate::app() else { return false };
    let same = NOW.with_borrow(|now| {
        now.as_ref().is_some_and(|p| {
            p.session == session && card::plays(p, path) && p.artifact == key && p.kind == kind
                && p.drag.is_none() && card::reusable(&app, p)
        })
    });
    same && restore()
}

fn restore() -> bool {
    let (Some(main), Some(app)) = (crate::window(), crate::app()) else {
        return false;
    };
    check_route(&app);
    let Some((session, generation)) = NOW.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|p| p.drag.is_none())
            .map(|p| (p.session.clone(), p.generation))
    }) else {
        return false;
    };
    // The card of a shared recording is its place in the window.
    if names_shared(&session) && NOW.with_borrow(|now| now.as_ref().is_some_and(|p| p.kind == super::Kind::Audio)) {
        card::promote(card::Surface::Quick);
        close();
        main.window().set_minimized(false);
        return true;
    }
    if !publications_view::is_open(&app) || publications_view::session() != session {
        publications_view::open(&app, &main, &session);
    }
    if !current(generation) || !publications_view::is_open(&app) {
        return false;
    }
    card::promote(card::Surface::Gallery);
    main.global::<PublicationsBridge>().set_playing(true);
    close();
    main.window().set_minimized(false);
    crate::commands::show_hints(&app, &main);
    true
}

#[cfg(feature = "e2e")]
pub(crate) fn inspect() -> Option<(i32, f32, bool)> {
    let pip = window()?;
    let b = pip.global::<PlaybackBridge>();
    Some((b.get_item_generation(), b.get_position(), b.get_playing()))
}

#[cfg(feature = "e2e")]
pub(crate) fn press(key: &str) -> bool {
    window().is_some_and(|pip| pip.global::<PlaybackBridge>().invoke_key(key.into(), false))
}
