//! Quick audio and the floating player share NOW. Expanding a quick clip
//! keeps its output, download, pause state, waveform and exact playhead.

use super::{Kind, NOW, Playing, Request, client, floating, open_item};
use crate::{App, PlaybackBridge, artifacts_view};
use slint::ComponentHandle;

pub(super) struct Card {
    pub id: String,
    pub surface: Surface,
}

#[derive(PartialEq)]
pub(super) enum Surface {
    Quick,
    Floating,
    Gallery,
}

pub(super) fn valid(app: &App, playing: &Playing) -> bool {
    playing.card.as_ref().is_none_or(|card| {
        client::current(app)
            && artifacts_view::current_media(&app.engine.borrow(), &card.id)
                .is_some_and(|request| request.key == playing.artifact)
    })
}

/// Revoke an old card before a fallback retry can request more bytes.
pub(crate) fn reconcile_card(app: &App) -> bool {
    let stale = NOW.with_borrow(|now| now.as_ref().is_some_and(|p| !valid(app, p)));
    if stale {
        super::endpoint_changed();
    }
    !stale
}

pub(crate) fn controls_card(app: &App, request: &Request) -> bool {
    NOW.with_borrow(|now| {
        let Some(p) = now.as_ref() else { return false };
        if p.session != request.session || p.path != request.path || p.kind != request.kind
            || p.state.failed.is_some() || !client::current(app)
            || (p.video.is_none() && p.ticker.is_none())
        {
            return false;
        }
        p.artifact == request.key || (p.card.is_none() && artifacts_view::gallery_matches(
            &app.engine.borrow(), &p.session, &p.path, &p.artifact, &request.key,
        ))
    })
}

pub(crate) fn show_card(app: &App, id: &str, request: Request, quick: bool) {
    let Some(window) = crate::window() else {
        return;
    };
    let inline = quick && !clarp_core::all_hosts::is_peer_session(&request.session);
    let audio = request.kind == Kind::Audio;
    if controls_card(app, &request) {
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
        let card = Card { id: id.into(), surface };
        open_item(app, request, Some(card));
    }

    let bridge = window.global::<PlaybackBridge>();
    if bridge.get_has_rate() && (quick || floating::toggle()) {
        if audio && !inline {
            window.global::<crate::ArtifactBridge>().set_player_audio(super::active_key().unwrap_or_default().into());
        }
    } else {
        let error = bridge.get_message();
        super::close();
        // i18n: chat media card, opening a separate player window failed
        let why = if error.is_empty() {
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
    }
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

pub(super) fn refresh_audio() {
    // Closing can be part of a refresh (a changed Host). Never re-enter it.
    let _ = slint::invoke_from_event_loop(|| {
        if let Some(app) = crate::app() {
            app.refresh(&[clarp_engine::Change::Updates]);
        }
    });
}
