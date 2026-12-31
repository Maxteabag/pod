//! Bind a play button to the row that was drawn. A bare id is insufficient
//! after switching chats, replacing a pairing or publishing a new revision.

use clarp_core::{all_hosts, artifact_summary::sha256_hex, chat_key::names_shared};
use clarp_engine::{Engine, publications::{Publication, published_path}};
use slint::{Model, SharedString};
use std::{cell::{Cell, RefCell}, rc::Rc, time::Duration};

use crate::org_view::cards as page;
use crate::people_view::{rows, things};
use crate::{App, playback};

use super::{card_item, name_of_file, unavailable};

struct PendingVideo {
    id: String,
    session: String,
    key: String,
    surface: SharedString,
    overlay: SharedString,
    pane: SharedString,
    active_session: String,
    queued: Cell<bool>,
}

impl PendingVideo {
    fn visible(&self, app: &App, window: &crate::AppWindow) -> bool {
        window.get_surface() == self.surface && window.get_overlay() == self.overlay
            && (self.surface != "chats"
                || (app.active_id() == self.pane && app.active_session() == self.active_session))
    }

    fn current(&self, engine: &Engine) -> Option<playback::Request> {
        let row = super::scoped_row(engine, &self.id, &self.session)?;
        if row["type"] != "video" || !super::can_use_id(engine, &self.id, &row) {
            return None;
        }
        request_for_row(engine, &row).filter(|r| r.key == self.key)
    }
}

thread_local! {
    static PENDING_VIDEO: RefCell<Option<Rc<PendingVideo>>> = const { RefCell::new(None) };
}

pub(super) fn open_video(app: &App, window: &crate::AppWindow, id: &str, request: playback::Request) {
    cancel_video_open();
    if !app.engine.borrow().media_card_refreshing(&request.session, id) {
        playback::show_card(app, id, request, false);
        return;
    }
    PENDING_VIDEO.set(Some(Rc::new(PendingVideo {
        id: id.into(),
        session: request.session,
        key: request.key,
        surface: window.get_surface(),
        overlay: window.get_overlay(),
        pane: app.active_id(),
        active_session: app.active_session().to_string(),
        queued: Cell::new(false),
    })));
}

pub(crate) fn cancel_video_open() {
    PENDING_VIDEO.take();
}

pub(super) fn cancel_hidden_video(app: &App, window: &crate::AppWindow) {
    PENDING_VIDEO.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|pending| !pending.visible(app, window)) {
            slot.take();
        }
    });
}

pub(super) fn settle_video_open(app: &App) {
    let Some(pending) = PENDING_VIDEO.with_borrow(Clone::clone) else { return };
    let Some(window) = crate::window() else { cancel_video_open(); return };
    {
        let engine = app.engine.borrow();
        if !pending.visible(app, &window) || pending.current(&engine).is_none() {
            cancel_video_open();
            return;
        }
        if engine.media_card_refreshing(&pending.session, &pending.id) || pending.queued.replace(true) {
            return;
        }
    }
    slint::Timer::single_shot(Duration::ZERO, move || {
        if !PENDING_VIDEO.with_borrow(|slot| slot.as_ref().is_some_and(|p| Rc::ptr_eq(p, &pending))) {
            return;
        }
        pending.queued.set(false);
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else { cancel_video_open(); return };
        if app.engine.borrow().media_card_refreshing(&pending.session, &pending.id) {
            return;
        }
        cancel_video_open();
        let request = pending.current(&app.engine.borrow());
        if pending.visible(&app, &window) && let Some(request) = request {
            playback::show_card(&app, &pending.id, request, false);
        }
    });
}

/// Capture provenance once, while the selected publication is still in
/// this session's book. The selection key alone identifies only the bytes.
pub(crate) fn publication_key(
    engine: &Engine,
    session: &str,
    item: &Publication,
) -> Option<(String, Option<String>)> {
    let owner = engine.media_owner(session)?;
    let local = all_hosts::split(session).map_or(session, |(_, local)| local);
    let (asset, path) = published_path(&item.media_url)?;
    if asset != item.asset_id || item.key != format!("media:{asset}")
        || (!item.session.is_empty() && item.session != local)
        || !engine.publications(session).contains(item)
    {
        return None;
    }
    let id = &item.artifact_id;
    if !id.is_empty() {
        let row = engine.publication_row(session, id)?;
        if row["session"] != local || !std::ptr::eq(engine.form_owner(id)?, owner) {
            return None;
        }
        if matches!(item.artifact_type.as_str(), "audio" | "video") {
            if published_path(row["url"].as_str()?)?.1 != path { return None; }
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
                && r["url"].as_str().and_then(published_path).is_some_and(|(_, p)| p == path)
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
    if names_shared(id) {
        return request_for_row(engine, &*engine.artifact_row(&rows::shown(id))?);
    }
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
    request_for_row(engine, row)
}

pub(super) fn request_for_row(engine: &Engine, row: &serde_json::Value) -> Option<playback::Request> {
    let key = engine.media_card_key(row)?;
    let (_, path) = published_path(row["url"].as_str()?)?;
    Some(playback::Request {
        key,
        session: row["session"].as_str()?.to_owned(),
        kind: if matches!(row["type"].as_str(), Some("audio" | "podcast")) {
            playback::Kind::Audio
        } else {
            playback::Kind::Video
        },
        path,
        title: row["title"].as_str().unwrap_or_default().to_owned(),
        filename: name_of_file(row),
        poster: None,
        duration_ms: row["duration_ms"].as_i64().unwrap_or_default(),
        autoplay: true,
    })
}

fn displayed(app: &App, card: &crate::ArtifactItem) -> Option<playback::Request> {
    let id = card.id.as_str();
    let mut request = current(&app.engine.borrow(), id)?;
    let here = names_shared(id) || request.session == app.active_session();
    if card.player_key != request.key.as_str() || !here {
        return None;
    }
    request.title = card.title.to_string();
    Some(request)
}

pub(crate) fn expand_selected(app: &App) -> bool {
    let Some(card) = super::selected(app).and_then(|id| card_item(app, &id))
        .filter(|c| !c.player_key.is_empty()) else { return false };
    if app.overlay.borrow().is_empty() {
        expand(app, &card);
    } else {
        unavailable(app);
    }
    true
}

fn expand(app: &App, card: &crate::ArtifactItem) {
    let Some(request) = displayed(app, card) else {
        unavailable(app);
        return;
    };
    if request.kind == playback::Kind::Video && playback::native_video_cards()
        && let Some(window) = crate::window()
    {
        open_video(app, &window, &card.id, request);
    } else {
        playback::show_card(app, &card.id, request, false);
    }
}

/// Does what a button or a key of a playable card is for. False when it is
/// no such card, or shows something else by now.
pub(crate) fn use_player(app: &App, window: &crate::AppWindow, card: &crate::ArtifactItem, action: &str) -> bool {
    if displayed(app, card).is_none() {
        return false;
    }
    match action {
        "expand" => expand(app, card),
        "open" => super::open(app, window, &card.id),
        "seek" if controls(app, card, false) => playback::seek_by(10.0),
        "back" if controls(app, card, false) => playback::seek_by(-10.0),
        "stop" if controls(app, card, true) => playback::close(),
        "newer" => things::play_newer(app, window, &card.id),
        _ => {}
    }
    true
}

/// A click or accessible action may originate in an inactive split. Check
/// the issuing pane before moving focus, then verify again after its pump.
pub(super) fn clicked(
    app: &App, window: &crate::AppWindow, pane: &str, id: &str, key: &str, action: &str,
) {
    if pane == page::PLACE {
        let card = page::drawn(app, window, id).filter(|card| card.player_key == key);
        if !card.is_some_and(|card| use_player(app, window, &card, action)) {
            unavailable(app);
        }
        return;
    }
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
        app.active_id() == pane && c.player_key == key && app.overlay.borrow().is_empty() && displayed(app, c).is_some()
    }) else {
        unavailable(app);
        return;
    };
    app.focus_transcript();
    use_player(app, window, &card, action);
}

// The quick player uses the primary audio output. A peer must use its
// own authenticated stream, even if both endpoints have the same URL.
// `shown` names the version of what an organization shares, else the card.
pub(super) fn quick(app: &App, id: &str, shown: &str, library: bool) {
    // One that an organization shares can be opened from a page without cards.
    let request = if library || names_shared(id) {
        current(&app.engine.borrow(), shown)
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
