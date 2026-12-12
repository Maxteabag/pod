//! Bind a play button to the row that was drawn. A bare id is insufficient
//! after switching chats, replacing a pairing or publishing a new revision.

use clarp_core::{all_hosts, artifact_summary::sha256_hex};
use clarp_engine::{Engine, publications::{Publication, host_media_path}};
use slint::Model;

use crate::{App, playback};

use super::{card_item, unavailable};

/// Capture provenance once, while the selected publication is still in
/// this session's book. The selection key alone identifies only the bytes.
pub(crate) fn publication_key(
    engine: &Engine,
    session: &str,
    item: &Publication,
) -> Option<(String, Option<String>)> {
    let owner = engine.media_owner(session)?;
    let local = all_hosts::split(session).map_or(session, |(_, local)| local);
    let (asset, path) = host_media_path(&item.media_url)?;
    if asset != item.asset_id || item.key != format!("media:{asset}")
        || (!item.session.is_empty() && item.session != local)
        || !engine.publications(session).contains(item)
    {
        return None;
    }
    let id = &item.artifact_id;
    if !id.is_empty() {
        let row = engine.publication_artifact(session, id)?;
        if row["session"] != local || !std::ptr::eq(engine.form_owner(id)?, owner) {
            return None;
        }
        if matches!(item.artifact_type.as_str(), "audio" | "video") {
            if host_media_path(row["url"].as_str()?)?.1 != path { return None; }
            let mut row = row.clone();
            row["session"] = session.into();
            let key = engine.media_card_key(&row)?;
            return Some((key, Some(id.clone())));
        }
    } else {
        // A positively identified bare file may share a unique current
        // card. Never re-resolve this decision from a future book.
        let mut matching = engine.update_artifacts().iter().filter(|r| {
            r["session"] == session && r["type"] == item.kind.name()
                && r["url"].as_str().and_then(host_media_path).is_some_and(|(_, p)| p == path)
        });
        if let Some(row) = matching.next() && matching.next().is_none()
            && let Some(key) = engine.media_card_key(row)
        {
            return Some((key, Some(row["artifact_id"].as_str()?.to_owned())));
        }
    }
    // Files without an inline media card have their own scoped checkpoint.
    let identity = serde_json::to_string(&(
        owner.verified_artifact_scope()?, session, &owner.roster().find(local)?.agent_id,
        id, &item.key, &path, item.created_at,
    )).ok()?;
    Some((format!("publication:{}", sha256_hex(&identity)), None))
}

pub(crate) fn current(engine: &Engine, id: &str) -> Option<playback::Request> {
    // Only the current list can authorize a card. A book can still hold
    // the old publication after removal from the transcript.
    let mut rows = engine
        .update_artifacts()
        .iter()
        .filter(|r| r["artifact_id"] == id);
    let row = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    let key = engine.media_card_key(row)?;
    let (_, path) = host_media_path(row["url"].as_str()?)?;
    Some(playback::Request {
        key,
        session: row["session"].as_str()?.to_owned(),
        kind: if row["type"] == "audio" {
            playback::Kind::Audio
        } else {
            playback::Kind::Video
        },
        path,
        title: row["title"].as_str().unwrap_or_default().to_owned(),
        poster: None,
        duration_ms: row["duration_ms"].as_i64().unwrap_or_default(),
        autoplay: true,
    })
}

fn displayed(app: &App, card: &crate::ArtifactItem) -> Option<playback::Request> {
    let id = card.id.as_str();
    let mut request = current(&app.engine.borrow(), id)?;
    if card.player_key != request.key.as_str() || request.session != app.active_session() {
        return None;
    }
    request.title = card.title.to_string();
    Some(request)
}

pub(crate) fn expand_selected(app: &App) -> bool {
    let Some(card) = super::selected(app).and_then(|id| card_item(app, &id))
        .filter(|c| !c.player_key.is_empty()) else { return false };
    expand(app, &card);
    true
}

fn expand(app: &App, card: &crate::ArtifactItem) {
    let Some(request) = displayed(app, card).filter(|_| app.overlay.borrow().is_empty()) else {
        unavailable(app);
        return;
    };
    playback::show_card(app, &card.id, request, false);
}

/// A click or accessible action may originate in an inactive split. Check
/// the issuing pane before moving focus, then verify again after its pump.
pub(super) fn clicked(
    app: &App, window: &crate::AppWindow, pane: &str, id: &str, key: &str, action: &str,
) {
    let drawn = app.pane_state.borrow().iter().any(|p| {
        p.is_shown() && p.id == pane && p.card_models().any(|cards| {
            cards.iter().any(|c| c.id == id && c.player_key == key)
        })
    });
    if !drawn || key.is_empty() || window.get_surface() != "chats" || !app.overlay.borrow().is_empty() {
        unavailable(app);
        return;
    }
    window.invoke_pane_activated(pane.into());
    let Some(card) = card_item(app, id).filter(|c| {
        app.active_id() == pane && c.player_key == key && displayed(app, c).is_some()
    }) else {
        unavailable(app);
        return;
    };
    app.focus_transcript();
    match action {
        "expand" => expand(app, &card),
        "open" => super::open(app, window, id),
        "seek" if controls(app, &card, false) => playback::seek_by(10.0),
        "stop" if controls(app, &card, true) => playback::close(),
        _ => {}
    }
}

// The quick player uses the primary audio output. A peer must use its
// own authenticated stream, even if both endpoints have the same URL.
pub(super) fn quick(app: &App, id: &str, library: bool) {
    let request = if library {
        current(&app.engine.borrow(), id)
    } else {
        card_item(app, id).and_then(|card| displayed(app, &card))
    };
    let Some(request) = request.filter(|r| r.kind == playback::Kind::Audio) else {
        // i18n: audio card, no verified recording is available
        app.engine.borrow_mut().report_error(&clarp_core::tr!("Audio unavailable"));
        slint::Timer::single_shot(std::time::Duration::ZERO, super::pump);
        return;
    };
    playback::show_card(app, id, request, true);
}

pub(super) fn controls(app: &App, card: &crate::ArtifactItem, stop: bool) -> bool {
    displayed(app, card).is_some_and(|r| playback::controls_card(app, &r, stop))
}
