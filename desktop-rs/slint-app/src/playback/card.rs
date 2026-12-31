//! Quick audio and the floating player share NOW. Expanding a quick clip
//! keeps its output, download, pause state, waveform and exact playhead.

use super::{Kind, NOW, Playing, Request, client, floating, open_item};
use crate::{App, PlaybackBridge, artifacts_view, people_view};
use clarp_core::chat_key::names_shared;
use slint::ComponentHandle;

pub(super) struct Card {
    pub(super) id: String,
    watch: std::sync::Arc<clarp_engine::MediaCard>,
    pub surface: Surface,
    /// The media the card itself names; a chapter may play from a file of its own.
    pub(super) path: String,
    pub(super) start: Option<f64>,
}

/// Whether the player has this media, or a chapter of the card that names it.
pub(super) fn plays(p: &Playing, path: &str) -> bool {
    p.card.as_ref().map_or(p.path.as_str(), |card| card.path.as_str()) == path
}

#[derive(PartialEq)]
pub(super) enum Surface {
    Quick,
    Floating,
    Gallery,
}

pub(super) fn valid(app: &App, playing: &Playing) -> bool {
    client::current(app) && playing.card.as_ref().is_none_or(|card| {
        app.engine.borrow().media_card_current(&card.watch)
    })
}

pub(super) fn reusable(app: &App, playing: &Playing) -> bool {
    playing.state.failed.is_none() && (playing.video.is_some() || playing.video_source.is_some() || playing.ticker.is_some())
        && valid(app, playing)
}

pub(super) fn may_retry(app: &App, playing: &Playing) -> bool {
    playing.card.as_ref().is_none_or(|card| app.engine.borrow().media_card_may_retry(&card.watch))
}

/// What is played of a shared recording stays the version it is now, also
/// when its card gets a newer one. The answer names that version.
fn keep_version(app: &App, id: &str, request: &mut Request) -> String {
    if !names_shared(&request.session) {
        return id.to_owned();
    }
    people_view::things::keep_up(app, &request.session);
    request.session = people_view::rows::pin(app, &request.session);
    request.session.clone()
}

/// Names what is open: the chat it came with, or the version of a recording
/// that an organization shares.
pub(crate) fn playing_session() -> String {
    NOW.with_borrow(|now| now.as_ref().map(|p| p.session.clone()).unwrap_or_default())
}

/// Whether it plays on, or is about to.
pub(crate) fn sounding() -> bool {
    NOW.with_borrow(|now| now.as_ref().is_some_and(|p| {
        if p.ticker.is_some() {
            matches!(super::audio::primary_state(&p.artifact).0, "playing" | "preparing")
        } else {
            !p.state.paused && !p.state.ended && p.state.failed.is_none()
        }
    }))
}

/// Mounts audio where the user left it on any device, and anything else as it is.
pub(super) fn mount(app: &App, id: &str, mut request: Request, surface: Surface) -> bool {
    let id = &keep_version(app, id, &mut request);
    let path = request.path.clone();
    let start = (request.kind == Kind::Audio).then(|| super::audio::kept_start(app, id, &mut request)).flatten();
    mount_at(app, id, request, surface, path, start)
}

pub(super) fn mount_at(app: &App, id: &str, mut request: Request, surface: Surface, path: String, start: Option<f64>) -> bool {
    let id = &keep_version(app, id, &mut request);
    let watch = app.engine.borrow_mut().watch_media_card(&request.session, id, &request.key);
    let Some(watch) = watch else {
        artifacts_view::unavailable(app);
        return false;
    };
    open_item(app, request, Some(Card { id: id.to_owned(), watch, surface, path, start }));
    true
}

pub(crate) fn open_publication(app: &App, id: Option<&str>, request: Request) -> bool {
    if let Some(id) = id {
        mount(app, id, request, Surface::Gallery)
    } else {
        super::open(app, request);
        true
    }
}

/// Revoke an old card before a fallback retry can request more bytes.
pub(super) fn reconcile_card(app: &App) -> bool {
    let stale = NOW.with_borrow(|now| now.as_ref().is_some_and(|p| !valid(app, p)));
    if stale {
        super::endpoint_changed();
    }
    !stale
}

pub(crate) fn controls_card(app: &App, request: &Request, stop: bool) -> bool {
    NOW.with_borrow(|now| {
        now.as_ref().is_some_and(|p| {
            p.session == request.session && plays(p, &request.path) && p.kind == request.kind
                && p.artifact == request.key && p.card.is_some()
                && if stop { valid(app, p) } else { reusable(app, p) }
        })
    })
}

pub(crate) fn show_card(app: &App, id: &str, request: Request, quick: bool) {
    let Some(window) = crate::window() else {
        return;
    };
    if controls_card(app, &request, false) {
        if quick {
            super::toggle();
            return;
        }
        if floating::reveal() {
            return;
        }
        promote(Surface::Floating);
    } else {
        let surface = if quick { Surface::Quick } else { Surface::Floating };
        if !mount(app, id, request, surface) { return; }
    }

    let bridge = window.global::<PlaybackBridge>();
    if (!bridge.get_has_rate() && !bridge.get_has_system_player()) || (!quick && !floating::toggle()) {
        let error = bridge.get_message();
        super::close();
        let why = if error.is_empty() {
            // i18n: Media card error when opening a separate player window fails.
            clarp_core::tr!("Could not open the floating player")
        } else {
            error.to_string()
        };
        app.engine.borrow_mut().set_artifact_problem(id, &why);
        crate::pump();
    }
}

pub(super) fn promote(surface: Surface) {
    let quick = NOW.with_borrow_mut(|now| {
        let Some(p) = now.as_mut() else { return false };
        let Some(card) = p.card.as_mut() else {
            return false;
        };
        let was_quick = card.surface == Surface::Quick && p.ticker.is_some();
        card.surface = surface;
        if was_quick {
            super::start_ticker(p);
        }
        was_quick
    });
    if quick {
        super::follow_audio();
        bind_clock();
    }
}

pub(super) fn bind_clock() {
    let key = NOW.with_borrow(|now| {
        let p = now.as_ref()?;
        let card = p.card.as_ref()?;
        (p.kind == Kind::Audio && (p.video.is_some() || card.surface != Surface::Quick))
            .then(|| p.artifact.clone())
    });
    if let (Some(key), Some(window)) = (key, crate::window()) {
        window.global::<crate::ArtifactBridge>().set_player_audio(key.into());
    }
}

pub(super) fn quick(p: &Playing) -> bool {
    p.card.as_ref().is_some_and(|c| c.surface == Surface::Quick)
}

pub(crate) fn quick_ended() {
    if NOW.with_borrow(|now| {
        now.as_ref()
            .filter(|p| p.ticker.is_some())
            .and_then(|p| p.card.as_ref())
            .is_some_and(|c| c.surface == Surface::Quick)
    }) {
        super::close();
    }
}

pub(crate) fn audio_state(key: &str) -> Option<super::mpv::State> {
    NOW.with_borrow(|now| {
        let p = now.as_ref()?;
        (p.artifact == key && p.kind == Kind::Audio && p.video.is_some()).then(|| p.state.clone())
    })
}

pub(crate) fn refresh_audio() {
    // Closing can be part of a refresh. Fold queued transitions into
    // one projection of the latest state on the next UI turn.
    thread_local! { static QUEUED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if QUEUED.with(|q| q.replace(true)) { return; }
    let _ = slint::invoke_from_event_loop(|| {
        QUEUED.with(|q| q.set(false));
        if let Some(app) = crate::app() {
            artifacts_view::refresh_audio_cards(&app);
        }
    });
}
