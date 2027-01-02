//! Artifact cards in the chat: thin Slint bridge bindings over
//! [`clarp_presenter::artifacts`].

use crate::control::bindings::*;
use std::borrow::Cow;
use std::time::{Duration, Instant};

use clarp_core::chat_key::names_shared;
use clarp_core::own_sharing::LeftThere;
use clarp_core::tr;
use clarp_engine::{Change, Engine};
use clarp_presenter::artifacts::{self as presenter, text};
use serde_json::Value;
use slint::{ComponentHandle, Model};

#[allow(unused_imports)]
pub(crate) use clarp_presenter::artifacts::{badge, card_label, host_path, is_report};
pub use clarp_presenter::artifacts::{clock_now, countdown};

use crate::form_server::FormContext;
use crate::{App, AppWindow, ArtifactBridge, ArtifactItem, org_view};

// i18n-screen: artifacts

mod actions;
mod browser;
mod cards;
pub(crate) mod copies;
pub(crate) use copies::StagedCopy;
mod downloads;
mod html_preview;
mod keeper;
#[cfg(feature = "embedded-webview")]
pub(crate) use keeper::media_of;
pub(crate) use keeper::{kept_media, kept_path};
mod media;
pub(crate) use media::{cancel_video_open, current as current_media, expand_selected, publication_key, request_for_row, use_player};
mod navigation;
mod pictures;
mod posters;
#[cfg(test)]
mod tests;

pub(crate) use actions::DeleteConfirmation;
use actions::Question;
#[allow(unused_imports)]
pub use browser::{
    cancel_pending_open, html_report, open, open_in_browser, open_in_browser_here, rich_html, serve_html_url,
    settle_hydration,
};
pub(crate) use browser::{
    cancel_hidden_open, open_report_in_browser, open_row, open_version, open_version_in_browser, unavailable,
};
pub use downloads::settle_downloads;
pub(crate) use cards::{plain_cards, refresh_audio_cards};
pub use cards::{CardState, artifact_item, card_with_overrides, media_changed, update_cards};
pub(crate) use downloads::{open_artifact_externally, save_artifact_file, save_new_file, settle_files, settle_shared};
pub use navigation::{
    COORDINATION_PREFIX, activate, card_rect, has_cards, image_key,
    image_view_moved, leave, nudge, on_screen, reachable, receipt_linked, seeking,
    selected, selected_hints, show_decision, show_work, step, stop, take_return, tile, toggle_live,
};
#[cfg(feature = "e2e")]
pub use navigation::{card_heights, selectables};
#[cfg(test)]
pub(crate) use navigation::work_target;
pub use pictures::with_images;
#[cfg(feature = "e2e")]
pub(crate) use pictures::evict_reusable_pictures;
#[cfg(all(feature = "e2e", target_os = "linux"))]
pub(crate) use pictures::pictures_landed;
pub(crate) use pictures::{INLINE_PICTURE_SIDE, PICTURES_MAX_BYTES, give_back_freed_memory, trim_caches, viewport_changed as picture_viewport_changed};

use browser::opens_in_browser;
use cards::card_key;
use downloads::name_of_file;
use navigation::{SEEK, card_shown, hint_clicked};

thread_local! {
    static ARMED_DELETE: std::cell::RefCell<DeleteConfirmation> = std::cell::RefCell::default();
}

pub fn choose(app: &App, id: &str, index: i32) {
    let Some(card) = card_item(app, id).filter(|c| c.pending) else {
        return;
    };
    let options = card.options.row_count();
    if index < 0 || index as usize > options || (index as usize == options && !card.allow_custom) {
        return;
    }
    if !Question::bind(app, id) {
        unavailable(app);
        return;
    }
    app.artifact_choices.borrow_mut().insert(id.to_owned(), index);
    *app.artifact_editing.borrow_mut() = if index as usize == options {
        id.to_owned()
    } else {
        String::new()
    };
    *app.artifact_cursor.borrow_mut() = id.to_owned();
    app.refresh(&[Change::Updates]);
}

pub fn card_item(app: &App, id: &str) -> Option<ArtifactItem> {
    app.active_messages()?
        .iter()
        .flat_map(|row| row.artifacts.iter().collect::<Vec<_>>())
        .find(|a| a.id == id)
}

/// Pointer callbacks on ordinary cards carry only the ID. In a split
/// workspace a click can come from a pane other than the focused one.
fn open_split_card(app: &App, window: &AppWindow, id: &str, browser_only: bool) -> bool {
    if names_shared(id) || app.pane_state.borrow().len() < 2 || !app.engine.borrow().all_hosts() {
        return false;
    }
    let (first, ambiguous) = {
        let panes = app.pane_state.borrow();
        let mut cards = panes.iter().filter(|pane| pane.is_shown()).filter_map(|pane| {
            let card = pane.card_models().find_map(|model| model.iter().find(|card| card.id == id))?;
            Some((pane.session.clone(), card.kind))
        });
        let first = cards.next();
        let ambiguous = cards.any(|card| Some(&card) != first.as_ref());
        (first, ambiguous)
    };
    let Some((session, kind)) = first else { return false };
    let target = Some((session.as_str(), kind.as_str()));
    cancel_pending_open(app);
    if ambiguous {
        unavailable(app);
    } else if browser_only {
        *app.artifact_cursor.borrow_mut() = id.to_owned();
        browser::open_browser_for(app, id, target);
    } else {
        browser::open_card(app, window, id, target);
    }
    true
}

/// The longest answer in the user's own words. A longer one is not sent: it
/// would reach the agent without its end.
const ANSWER_MAX: usize = 4000;

pub fn send(app: &App, id: &str) {
    let Some(card) = card_item(app, id).filter(|c| c.pending) else {
        return;
    };
    let own = card.allow_custom && card.chosen == card.options.row_count() as i32;
    if own {
        let written: String = app
            .artifact_drafts
            .borrow()
            .get(id)
            .map(|d| d.trim().to_owned())
            .unwrap_or_default();
        if written.chars().count() > ANSWER_MAX {
            app.engine
                .borrow_mut()
                // i18n: form card status: the answers are larger than the computer accepts
                .set_artifact_problem(id, &tr!("The answers are too long to send. Shorten the text."));
            app.refresh(&[Change::Updates]);
            return;
        }
        if written.is_empty() {
            // i18n: decision card status: Send was pressed with the answer field empty
            app.engine
                .borrow_mut()
                // i18n: Artifact question form, validation message prompting the user to write a custom answer
                .set_artifact_problem(id, &tr!("Choose an answer first: write one"));
            app.refresh(&[Change::Updates]);
            return;
        }
        app.artifact_editing.borrow_mut().clear();
        app.focus_transcript();
        Question::submit(app, id, "resolve", serde_json::json!({"answer": {"text": written}}));
        pump();
        return;
    }
    let Some(option) = usize::try_from(card.chosen)
        .ok()
        .and_then(|i| card.options.row_data(i))
    else {
        // i18n: decision card status: Send was pressed before an answer was chosen (keys 1 to 9 choose)
        app.engine
            .borrow_mut()
            // i18n: Artifact question form, validation message prompting selection with a number key
            .set_artifact_problem(id, &tr!("Choose an answer first (1-9)"));
        app.refresh(&[Change::Updates]);
        return;
    };
    let body = if card.approval {
        serde_json::json!({"choice": if option.id == "yes" { "accepted" } else { "rejected" }})
    } else {
        serde_json::json!({"answer": {"option_id": option.id.as_str()}})
    };
    Question::submit(app, id, "resolve", body);
    pump();
}

pub(crate) fn control_decision(app: &App, id: &str, dismiss: bool, params: &Value) -> Result<(), String> {
    let card = card_item(app, id).ok_or("decision unavailable")?;
    if !card.pending || !Question::bind(app, id) {
        return Err("open the pending decision's chat".into());
    }
    if dismiss {
        Question::submit(app, id, "dismiss", serde_json::json!({}));
    } else if let Some(text) = params["custom_text"].as_str().filter(|s| !s.trim().is_empty()) {
        Question::submit(app, id, "resolve", serde_json::json!({"answer":{"text":text}}));
    } else {
        let index = card.options.iter().position(|o| params["option_id"] == o.id.as_str()).ok_or("unknown option")?;
        choose(app,id,index as i32);
        send(app,id);
    }
    Ok(())
}

pub fn discard(app: &App, id: &str) {
    // An organization keeps it, and whoever shared it.
    if names_shared(id) {
        return;
    }
    // What others read too is thrown away when the person says so.
    let there = app.engine.borrow().artifact_row(id).map_or(LeftThere::Nothing, |row| LeftThere::of(&row));
    if there != LeftThere::Nothing && !crate::control::at_their_word() {
        return;
    }
    // A replacement question must never turn the second Delete into a dismissal.
    let confirming = ARMED_DELETE.with_borrow(|armed| armed.id() == Some(id));
    if !confirming
        && let Some(card) = card_item(app, id)
        && matches!(card.kind.as_str(), "decision" | "question")
    {
        // Selecting a different question ends the previous card's confirmation.
        if ARMED_DELETE.with_borrow(|armed| armed.id().is_some()) {
            ARMED_DELETE.with_borrow_mut(DeleteConfirmation::cancel);
            app.refresh(&[Change::Updates]);
        }
        if card.pending {
            Question::submit(app, id, "dismiss", serde_json::json!({}));
            pump();
        }
        return;
    }
    let armed = ARMED_DELETE.with_borrow_mut(|a| a.click(&mut app.engine.borrow_mut(), id));
    if armed {
        *app.artifact_cursor.borrow_mut() = id.to_owned();
    }
    app.refresh(&[Change::Updates]);
    if !armed {
        pump();
    }
}

fn pump() {
    if let Some(app) = crate::app() {
        crate::pump_now(&app);
    }
}

/// Read the issuing engine's current row. An ID collision needs an explicit
/// publishing session, including for a publication outside Updates.
pub(crate) fn scoped_row<'a>(engine: &'a Engine, id: &str, session: &str) -> Option<Cow<'a, Value>> {
    if id.is_empty() {
        return None;
    }
    if session.is_empty() {
        // A bare ID can identify a sessionless peer file only while unique.
        return engine.artifact_row(id).filter(|row| {
            row["session"].as_str().unwrap_or_default().is_empty() && row["deleted_at"].is_null()
        });
    }
    let (row, state, _) = engine.selected_report_row(session, id)?;
    if state == clarp_engine::Hydration::Gone || !row["deleted_at"].is_null() {
        return None;
    }
    let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
    if row["session"].as_str().is_some_and(|s| !s.is_empty() && s != local && s != session) {
        return None;
    }
    if row["session"] == session {
        return Some(Cow::Borrowed(row));
    }
    // A peer's qualified projection can lag a detail response until the
    // next merge. Borrow a matching projection, including large HTML bytes.
    if let Some(merged) = engine.library_artifact(id, session)
        && same_payload(row, merged)
    {
        return Some(Cow::Borrowed(merged));
    }
    let mut qualified = row.clone();
    qualified["session"] = session.into();
    Some(Cow::Owned(qualified))
}

fn same_payload(local: &Value, merged: &Value) -> bool {
    let (Some(a), Some(b)) = (local.as_object(), merged.as_object()) else { return false };
    let routing = |key: &str| matches!(key, "session" | "host");
    a.iter().all(|(k, v)| routing(k) || b.get(k) == Some(v))
        && b.keys().all(|k| routing(k) || a.contains_key(k))
}

/// Before handing a scoped selection to a bare-ID API, check exactly what
/// that API will resolve. Directory access is checked against the owner
/// both before resolving the path and at the file-manager handoff.
pub(crate) fn can_use_id(engine: &Engine, id: &str, row: &Value) -> bool {
    let Some(current) = engine.artifact_row(id) else { return false };
    if !std::ptr::eq(current.as_ref(), row)
        && (current["session"] != row["session"] || !same_payload(&current, row))
    {
        return false;
    }
    names_shared(id) || row_owner(engine, id, row).is_some()
}

/// Attachment bytes may be addressed relative to the Host or by its own URL.
pub(crate) fn artifact_host_url<'a>(owner: &Engine, raw: &'a str) -> Option<&'a str> {
    host_path(raw).or_else(|| {
        let base = url::Url::parse(owner.base_url()).ok()?;
        let url = url::Url::parse(raw).ok()?;
        clarp_core::endpoint::same_origin(&url, &base).then_some(raw)
    })
}

/// The active chat can change as the artifact pane takes focus. Resolve a
/// mounted report against its target, never against whichever pane has focus.
pub(crate) fn panel_row<'a>(engine: &'a Engine, id: &str) -> Option<Cow<'a, Value>> {
    match crate::updates_view::current_report_session(id) {
        Some(session) => scoped_row(engine, id, &session),
        None => engine.artifact_row(id),
    }
}

/// A unique ID also covers sessionless files. For a colliding report require
/// the paired Host and the qualified chat to agree before enabling actions.
pub(crate) fn row_owner<'a>(engine: &'a Engine, id: &str, row: &Value) -> Option<&'a Engine> {
    if row["artifact_id"] != id || !row["deleted_at"].is_null() {
        return None;
    }
    let session = row["session"].as_str().unwrap_or_default();
    let owner = engine.form_owner(id).or_else(|| engine.media_owner(session))?;
    if owner.connection_state() == "unauthorized"
        || (!session.is_empty() && engine.media_pairing_for(session) != owner.media_pairing_for(""))
    {
        return None;
    }
    Some(owner)
}

/// What a page may do. One of the person's own that others may have changed
/// is shut in like a page of theirs.
pub(crate) fn page_context(engine: &Engine, id: &str, row: &Value) -> Option<FormContext> {
    let theirs = match engine.shared_keeper(id) {
        Some(_) => row["others"] == true,
        None => row_owner(engine, id, row)?.may_be_by_others(row),
    };
    let page = page_identity(engine, id, row)?;
    Some(if theirs { page.shut() } else { page })
}

/// Whether its computer is still to say who wrote this page of the person's
/// own, whose text is here. It is asked before the page opens.
fn waits_for_writer(engine: &Engine, id: &str, row: &Value) -> bool {
    engine.shared_keeper(id).is_none() && row_owner(engine, id, row).is_some_and(|owner| owner.waits_for_writer(row))
}

/// What a page is known again by while its text is still to come, and nobody
/// can say yet who wrote it. It is never shown by this.
///
/// A read-only page needs no journal or submit route. With a colliding ID
/// it can still have an isolated loopback URL. Never install a form bridge
/// unless the engine's submit and journal APIs agree about the owner.
fn page_identity(engine: &Engine, id: &str, row: &Value) -> Option<FormContext> {
    if let Some(keeper) = engine.shared_keeper(id) {
        if keeper.org().is_some() {
            return Some(FormContext::sealed(row, &keeper.scope, engine.media_pairing_for(id)));
        }
        // What was before looks as it did, and answers nothing.
        let mut context = FormContext::from_row(row, keeper.scope.clone(), false);
        context.pairing = engine.media_pairing_for(id);
        return (!context.interactive).then_some(context);
    }
    let owner = row_owner(engine, id, row)?;
    if let Some(context) = FormContext::for_artifact(engine, id, row) {
        if context.interactive && !can_use_id(engine, id, row) {
            return None;
        }
        return Some(context);
    }
    let mut context = FormContext::from_row(row, owner.form_event_origin(), false);
    context.pairing = owner.media_pairing_for("");
    (!context.interactive).then_some(context)
}

fn artifact(app: &App, id: &str) -> Option<Value> {
    let row = if crate::updates_view::current_report() == id {
        crate::updates_view::current_report_row(app, id)?
    } else {
        app.engine.borrow().artifact_by_id(id)?
    };
    if !can_use_id(&app.engine.borrow(), id, &row) {
        unavailable(app);
        return None;
    }
    Some(row)
}

pub fn plan_steps_markdown(app: &App, artifact_id: &str) -> String {
    let session = app.active_session();
    let engine = app.engine.borrow();
    let Some(artifact) = engine.artifact_row(artifact_id)
        .or_else(|| scoped_row(&engine, artifact_id, &session)) else {
        return String::new();
    };
    presenter::plan_steps_markdown(&artifact)
}

/// Compose the reader from a single selected row. The fallback report
/// sanitizes links with this row's Host, even when another Host owns its ID too.
pub(crate) fn report_detail(
    row: &Value, id: &str, hydration: clarp_engine::Hydration, origin: &str,
) -> Option<clarp_core::json::Object> {
    if row["artifact_id"] != id || hydration == clarp_engine::Hydration::Gone {
        return None;
    }
    let report = || clarp_core::text::report_for_artifact(std::slice::from_ref(row), id, origin);
    if !presenter::has_artifact_detail(row) {
        return report();
    }
    // Only research renders the raw report as part of a detail projection.
    let body = (row["type"] == "research").then(report).flatten();
    presenter::project_artifact_detail(row, id, hydration, body, opens_in_browser)
}

#[cfg(feature = "e2e")]
pub fn detail(app: &App, id: &str) -> Option<clarp_core::json::Object> {
    let engine = app.engine.borrow();
    let artifact = panel_row(&engine, id)?;
    let session = artifact["session"].as_str().unwrap_or_default();
    let (row, hydration, origin) = engine.selected_report_row(session, id)?;
    report_detail(row, id, hydration, origin)
}

pub fn bind(window: &AppWindow) {
    let bridge = window.global::<ArtifactBridge>();
    bridge.on_countdown_phase(|target, now| countdown(i64::from(target), i64::from(now)).0.into());
    bridge.on_countdown_clock(|target, now| countdown(i64::from(target), i64::from(now)).1.into());
    bridge.on_media_position(|played, started, now| {
        let seconds = played + if started >= 0 { (now - started).max(0) } else { 0 };
        format!("{}:{:02}", seconds / 60, seconds % 60).into()
    });
    bridge.set_now(clock_now());
    bridge.bind_link_clicked(|url| crate::open_link(&url));
    bridge.bind_hint(|id, action| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if org_view::cards::act(&app, &window, &id, &action) {
                return;
            }
            if matches!(action.as_str(), "open" | "browser")
                && open_split_card(&app, &window, &id, action == "browser")
            {
                app.refresh(&[Change::Updates]);
                crate::commands::show_hints(&app, &window);
            } else {
                hint_clicked(&app, &window, &id, &action);
            }
        }
    });
    html_preview::bind(&bridge);
    bridge.bind_image_visible(pictures::image_visible);
    bridge.bind_image_clicked(|pane, key, ticket, index| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            navigation::click_image(&app, &window, &pane, &key, ticket, index);
        }
    });
    bridge.bind_card_seek_active(|| SEEK.with_borrow(Option::is_some));
    bridge.bind_reader_moved(|| {
        SEEK.with(|s| s.borrow_mut().take());
    });
    bridge.bind_card_shown(|id, x, top, width, height, view_top, view_bottom| {
        card_shown(&id, x, top, width, height, view_top, view_bottom)
    });
    bridge.bind_choose(|id, index| {
        if let Some(app) = crate::app() {
            choose(&app, &id, index);
        }
    });
    bridge.bind_send(|id| {
        if let Some(app) = crate::app() {
            send(&app, &id);
        }
    });
    bridge.bind_draft_edited(|id, text| {
        if let Some(app) = crate::app() && Question::bind(&app, &id) {
            app.artifact_drafts
                .borrow_mut()
                .insert(id.to_string(), text.to_string());
        }
    });
    bridge.bind_editing_changed(|id, editing| {
        if let Some(app) = crate::app()
            && !editing
            && *app.artifact_editing.borrow() == id.as_str()
        {
            app.artifact_editing.borrow_mut().clear();
            app.refresh(&[Change::Updates]);
        }
    });
    bridge.bind_snooze_decision(|id, revision, seconds| {
        if let Some(app) = crate::app() {
            Question::snooze(&app, &id, i64::from(revision), u32::try_from(seconds).ok().filter(|&secs| secs > 0));
            crate::pump_now(&app);
        }
    });
    bridge.bind_discard(|id| {
        if let Some(app) = crate::app() {
            discard(&app, &id);
        }
    });
    bridge.bind_media_action(|pane, id, key, action| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            media::clicked(&app, &window, &pane, &id, &key, &action);
        }
    });
    bridge.bind_open(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && !open_split_card(&app, &window, &id, false)
        {
            open(&app, &window, &id);
        }
    });
    wake_tracking();
}

mod tracking;
pub use tracking::{sync_clock, wake_tracking};
