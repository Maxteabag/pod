//! Bind a play button to the row that was drawn. A bare id is insufficient
//! after switching chats, replacing a pairing or publishing a new revision.

use clarp_core::{all_hosts, artifact_summary::sha256_hex};
use clarp_engine::{Engine, publications::host_media_path};
use serde_json::Value;

use crate::{App, playback};

use super::{card_item, unavailable};

pub(super) fn key(engine: &Engine, row: &Value) -> Option<String> {
    let id = row["artifact_id"].as_str().filter(|id| !id.is_empty())?;
    let session = row["session"].as_str()?;
    let owner = engine.form_owner(id)?;
    let peer = !std::ptr::eq(owner, engine);
    let (server, local) = all_hosts::split(session).map_or((None, session), |(s, l)| (Some(s), l));
    if server != peer.then_some(owner.server_id())
        || local.trim().is_empty()
        || local.starts_with('@')
        || owner.media_pairing_for("")? != engine.media_pairing_for(session)?
        || !matches!(row["type"].as_str(), Some("audio" | "video"))
        || row["status"] != "ready"
    {
        return None;
    }
    host_media_path(row["url"].as_str()?)?;
    let scope = owner.verified_artifact_scope()?;
    let agent = owner.roster().find(local)?.agent_id.as_str();
    if row["agent_id"]
        .as_str()
        .is_some_and(|a| !a.is_empty() && a != agent)
    {
        return None;
    }
    let stamp = row["updated_at"].as_i64()?;
    let identity = serde_json::to_string(&(
        scope, session, agent, id, stamp, &row["created_at"], &row["version"],
        &row["revision"], &row["type"], &row["url"],
    )).ok()?;
    Some(format!("card:{}", sha256_hex(&identity)))
}

/// A gallery may still hold an older revision of the same card. A bare
/// published file has only its immutable asset identity.
pub(crate) fn gallery_matches(
    engine: &Engine,
    session: &str,
    path: &str,
    gallery: &str,
    card: &str,
) -> bool {
    if !host_media_path(path)
        .is_some_and(|(id, _)| gallery.strip_prefix("media:") == Some(id.as_str()))
    {
        return false;
    }
    let item = engine
        .publications(session)
        .iter()
        .find(|p| p.key == gallery);
    let Some(item) = item.filter(|p| !p.artifact_id.is_empty()) else {
        return true;
    };
    engine
        .held_publication_artifact(&item.artifact_id)
        .and_then(|row| key(engine, &row))
        .as_deref()
        == Some(card)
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
    let key = key(engine, row)?;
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

pub(super) fn expand(app: &App, id: &str, expected: &str) {
    let Some(request) = card_item(app, id)
        .filter(|c| c.player_key == expected && app.overlay.borrow().is_empty())
        .and_then(|card| displayed(app, &card))
    else {
        unavailable(app);
        return;
    };
    playback::show_card(app, id, request, false);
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
        unavailable(app);
        return;
    };
    playback::show_card(app, id, request, true);
}

pub(super) fn controls(app: &App, card: &crate::ArtifactItem) -> bool {
    displayed(app, card).is_some_and(|r| playback::controls_card(app, &r))
}
