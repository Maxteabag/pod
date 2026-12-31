//! Artifact cards in the chat: thin Slint bridge bindings over
//! [`clarp_presenter::artifacts`].

use crate::control::bindings::*;
use std::borrow::Cow;
use std::time::{Duration, Instant};

use clarp_core::tr;
use clarp_engine::{Change, Engine};
use clarp_presenter::artifacts::{self as presenter, CardHintInput, text};
use serde_json::Value;
use slint::{ComponentHandle, Model};

#[allow(unused_imports)]
pub(crate) use clarp_presenter::artifacts::{badge, card_label, host_path, is_report};
pub use clarp_presenter::artifacts::{clock_now, countdown};

use crate::form_server::FormContext;
use crate::{App, AppWindow, ArtifactBridge, ArtifactItem, ArtifactOption, CardHint};

// i18n-screen: artifacts

mod actions;
mod browser;
mod downloads;
mod html_preview;
mod media;
pub(crate) use media::{cancel_video_open, current as current_media, expand_selected, publication_key};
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
pub(crate) use browser::{cancel_hidden_open, open_report_in_browser, open_row, unavailable};
pub use downloads::settle_downloads;
pub(crate) use downloads::{open_artifact_externally, save_artifact_file, save_new_file, settle_files};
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
use navigation::{SEEK, card_shown, hint_clicked};

/// Maps pure [`presenter::ArtifactCardVm`] into a Slint [`ArtifactItem`].
pub fn artifact_item(artifact: &Value) -> ArtifactItem {
    let vm = presenter::project_artifact_card(artifact, opens_in_browser);
    let options: Vec<ArtifactOption> = vm
        .options
        .into_iter()
        .map(|o| ArtifactOption {
            id: o.id.into(),
            label: o.label.into(),
            detail: o.detail.into(),
            recommended: o.recommended,
        })
        .collect();
    let head: Vec<slint::SharedString> = vm.head.into_iter().map(slint::SharedString::from).collect();
    let first_row: Vec<slint::SharedString> =
        vm.first_row.into_iter().map(slint::SharedString::from).collect();
    let mut item = ArtifactItem {
        native_metrics: if vm.native_metrics.is_empty() {
            slint::ModelRc::default()
        } else {
            let metrics: Vec<_> = vm.native_metrics.into_iter().map(|m| crate::DashMetricTile {
                label: m.label.into(),
                value: m.value.into(),
                delta: m.delta.into(),
                tone: m.tone.into(),
            }).collect();
            slint::ModelRc::new(slint::VecModel::from(metrics))
        },
        id: vm.id.into(),
        label: vm.label.into(),
        kind: vm.kind.into(),
        outcome: vm.outcome.into(),
        failed: vm.failed,
        badge: vm.badge.into(),
        badge_failed: vm.badge_failed,
        title: vm.title.into(),
        summary: vm.summary.into(),
        progress: vm.progress.into(),
        form: vm.form,
        report: artifact["type"] == "html_report" || (artifact["type"] == "html_form" && is_report(artifact)),
        browser: vm.browser,
        action: vm.action.into(),
        repo: vm.repo.into(),
        current: vm.current.into(),
        current_blocked: vm.current_blocked,
        progress_value: vm.progress_value,
        progress_count: vm.progress_count.into(),
        revision: vm.revision.into(),
        release_state: vm.release_state.into(),
        file_info: vm.file_info.into(),
        media_length: vm.media_length.into(),
        media_seconds: vm.media_seconds,
        media_state: vm.media_state.into(),
        media_started: vm.media_started,
        media_text: vm.media_text.into(),
        files: vm.files.into(),
        additions: vm.additions.into(),
        deletions: vm.deletions.into(),
        preview: vm.preview.into(),
        sources: vm.sources.into(),
        spec_state: vm.spec_state.into(),
        question: vm.question.into(),
        context: vm.context.into(),
        approval: vm.approval,
        options: if options.is_empty() {
            slint::ModelRc::default()
        } else {
            slint::ModelRc::new(slint::VecModel::from(options))
        },
        pending: vm.pending,
        chosen: vm.chosen,
        allow_custom: vm.allow_custom,
        meta: vm.meta.into(),
        resolved: vm.resolved.into(),
        resolved_ok: vm.resolved_ok,
        answer: vm.answer.into(),
        delivery: vm.delivery.into(),
        data_note: vm.data_note.into(),
        head: if head.is_empty() {
            slint::ModelRc::default()
        } else {
            slint::ModelRc::new(slint::VecModel::from(head))
        },
        first_row: if first_row.is_empty() {
            slint::ModelRc::default()
        } else {
            slint::ModelRc::new(slint::VecModel::from(first_row))
        },
        rows_count: vm.rows_count.into(),
        countdown_note: vm.countdown_note.into(),
        countdown_cancelled: vm.countdown_cancelled,
        countdown_set: vm.countdown_set,
        countdown_at: vm.countdown_at,
        countdown_line: vm.countdown_line.into(),
        handoff_active: vm.handoff_active,
        handoff_until: vm.handoff_until,
        ..ArtifactItem::default()
    };
    if !vm.note.is_empty() {
        item.note_styled = crate::view::styled(&vm.note, false);
        item.note = vm.note.into();
    }
    item
}

/// What the window holds for the cards beyond the artifacts.
pub struct CardState<'a> {
    pub cursor: &'a str,
    pub choices: &'a std::collections::HashMap<String, i32>,
    pub drafts: &'a std::collections::HashMap<String, String>,
    pub editing: &'a str,
    pub seen_pending: &'a std::collections::HashSet<String>,
}

fn media_fields(item: &mut ArtifactItem) {
    use crate::platform::audio::MediaState;
    item.media_started = -1;
    item.media_played = 0;
    let state = if let Some(media) = crate::platform::audio::with(|audio| {
        audio.media().filter(|m| m.artifact == item.player_key.as_str()).cloned()
    }).flatten() {
        item.media_played = media.played.as_secs() as i32;
        item.media_started = media.since.map_or(-1, |since| clock_now() - since.elapsed().as_secs() as i32);
        media.state
    } else if let Some(state) = crate::playback::audio_state(&item.player_key) {
        item.media_played = state.position as i32;
        if let Some(why) = state.failed {
            MediaState::Failed(why)
        } else if !state.loaded || state.buffering {
            MediaState::Preparing
        } else if state.paused || state.ended {
            MediaState::Paused
        } else {
            MediaState::Playing
        }
    } else {
        item.media_state = "idle".into();
        item.media_text = Default::default();
        // i18n: Button on an idle audio card that starts playback.
        item.action = tr!("verb" => "Play").into();
        return;
    };
    let (state, said, action) = match &state {
        // i18n: audio card, state while the audio loads
        MediaState::Preparing => ("preparing", tr!("Preparing audio…"), tr!("verb" => "Play")),
        // i18n: audio card, state (verb, ongoing) and its button (imperative verb)
        MediaState::Playing => ("playing", tr!("Playing"), tr!("verb" => "Pause")),
        // i18n: audio card, state (past participle) and its button (imperative verb)
        MediaState::Paused => ("paused", tr!("Paused"), tr!("verb" => "Play")),
        // i18n: audio card button after playback failed (imperative verb)
        MediaState::Failed(why) => ("failed", why.clone(), tr!("verb" => "Play")),
    };
    item.media_state = state.into();
    item.media_text = said.into();
    item.action = action.into();
}

fn media_snapshot() -> String {
    crate::platform::audio::with(|audio| {
        audio
            .media()
            .map(|m| format!("{}{:?}{}", m.artifact, m.state, m.played.as_millis()))
    })
    .flatten()
    .unwrap_or_default()
}

thread_local! {
    static MEDIA_SHOWN: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static ARMED_DELETE: std::cell::RefCell<DeleteConfirmation> = std::cell::RefCell::default();
}

pub fn media_changed() {
    let now = media_snapshot();
    if now.is_empty() { crate::playback::quick_ended(); }
    if MEDIA_SHOWN.with(|m| *m.borrow() != now) {
        MEDIA_SHOWN.with(|m| *m.borrow_mut() = now);
        crate::playback::follow_audio();
        crate::playback::refresh_audio();
    }
}

/// Playback changes only the nested card models. Keep the transcript,
/// measurements and every unrelated card intact, including in split panes.
pub(crate) fn refresh_audio_cards(app: &App) {
    let overrides = crate::commands::overrides_of(&app.engine.borrow());
    let mut hints_changed = false;
    for pane in app.pane_state.borrow_mut().iter_mut() {
        let mut clock = false;
        for model in pane.card_models() {
            for (index, mut item) in model.iter().enumerate() {
                clock |= item.kind == "countdown" || item.handoff_active;
                if item.kind != "audio" || item.player_key.is_empty() { continue; }
                let old = item.clone();
                media_fields(&mut item);
                clock |= item.media_started >= 0;
                if old.action != item.action {
                    item.hints = slint::ModelRc::new(slint::VecModel::from(card_hints(&item, &overrides)));
                    hints_changed |= item.selected;
                }
                if item != old {
                    model.set_row_data(index, item);
                }
            }
        }
        pane.has_clock_artifact = clock;
    }
    sync_clock(app);
    if hints_changed && let Some(window) = crate::window() {
        crate::commands::show_hints(app, &window);
    }
}

pub fn card_with_overrides(
    artifact: &Value,
    engine: &Engine,
    state: &CardState,
    overrides: &crate::keymap::Overrides,
) -> ArtifactItem {
    let mut item = artifact_item(artifact);
    item.html_key = html_preview::key(engine, artifact).unwrap_or_default().into();
    item.selected = !state.cursor.is_empty() && item.id == state.cursor;
    item.status_text = match artifact["session"].as_str().filter(|s| !s.is_empty()) {
        Some(session) => engine.library_artifact_status(session, &item.id),
        None => engine.artifact_status(&item.id),
    }.into();
    item.status_tone = engine.artifact_status_tone(&item.id).name().into();
    if matches!(item.kind.as_str(), "audio" | "video") && !item.action.is_empty() {
        item.player_key = engine.media_card_key(artifact).unwrap_or_default().into();
    }
    if item.kind == "audio" && !item.action.is_empty() {
        if item.player_key.is_empty() {
            // i18n: Open the audio overview when playback is unavailable.
            item.action = tr!("Open canvas").into();
            // i18n: Audio card status when the source cannot be opened.
            item.media_text = tr!("Audio unavailable").into();
        } else {
            media_fields(&mut item);
        }
    }
    if let Some(poster) = posters::image(&item.player_key, artifact) {
        item.poster = poster;
        item.has_poster = true;
    }
    if item.pending {
        let session = artifact["session"].as_str().unwrap_or_default();
        let decision = &artifact["decision"];
        item.can_snooze = item.approval && engine.can_snooze_decision(session);
        item.snoozed = item.approval && engine.decision_is_snoozed(session, decision);
        item.decision_busy = engine.update_action_pending("decision", decision["decision_id"].as_str().unwrap_or_default());
        item.decision_revision = decision["revision"].as_i64().and_then(|revision| i32::try_from(revision).ok()).unwrap_or_default();
    }
    if item.pending && Question::has_answer(engine, item.id.as_str(), artifact) {
        let choices = item.options.row_count() + usize::from(item.allow_custom);
        item.chosen = state
            .choices
            .get(item.id.as_str())
            .copied()
            .filter(|c| (*c as usize) < choices)
            .unwrap_or(-1);
        item.draft = state
            .drafts
            .get(item.id.as_str())
            .cloned()
            .unwrap_or_default()
            .into();
        item.editing = item.allow_custom && state.editing == item.id.as_str();
    }
    item.keep_line = (item.pending && !item.meta.is_empty())
        || !item.delivery.is_empty()
        || state.seen_pending.contains(item.id.as_str());
    item.hints = slint::ModelRc::new(slint::VecModel::from(card_hints(&item, overrides)));
    if item.kind == "render_spec" && !item.spec_state.is_empty() {
        let form = engine.render_spec(&item.id);
        crate::form_view::spec_fields(
            &mut item,
            form,
            artifact.get("answered_label").and_then(Value::as_str),
        );
    }
    item
}

fn card_key(action: &str, overrides: &crate::keymap::Overrides) -> String {
    let default = match action {
        "artifact-open" => "O",
        "artifact-expand" => "Shift+O",
        "artifact-discard" => "Del",
        "artifact-back" => "Left",
        "artifact-forward" => "Right",
        "artifact-stop" => "S",
        _ => "",
    };
    crate::keymap::shown_or("pane", action, overrides, default)
}

fn card_hints(item: &ArtifactItem, overrides: &crate::keymap::Overrides) -> Vec<CardHint> {
    let armed_delete = ARMED_DELETE.with_borrow(|a| a.id() == Some(item.id.as_str()));
    let input = CardHintInput {
        id: item.id.as_str(),
        kind: item.kind.as_str(),
        pending: item.pending,
        approval: item.approval,
        allow_custom: item.allow_custom,
        editing: item.editing,
        chosen: item.chosen,
        option_labels: item.options.iter().map(|o| o.label.to_string()).collect(),
        action: item.action.as_str(),
        browser: item.browser,
        armed_delete,
    };
    let mut hints: Vec<_> = presenter::project_card_hints(&input, |action| card_key(action, overrides))
        .into_iter()
        .filter(|h| !item.player_key.is_empty() || !matches!(h.action.as_str(), "seek" | "stop"))
        .map(|h| CardHint {
            key: h.key.into(),
            label: h.label.into(),
            action: h.action.into(),
            chosen: h.chosen,
        })
        .collect();
    if !item.player_key.is_empty() {
        hints.insert(1.min(hints.len()), CardHint {
            key: card_key("artifact-expand", overrides).into(),
            // i18n: shortcut on a selected media card
            label: tr!("Float player").into(),
            action: "expand".into(),
            chosen: false,
        });
    }
    hints
}

/// Brings a row's cards up to date in place; whether any of them changed.
pub fn update_cards(model: &slint::VecModel<ArtifactItem>, cards: Vec<ArtifactItem>) -> bool {
    let same = model.row_count() == cards.len()
        && cards
            .iter()
            .enumerate()
            .all(|(i, c)| model.row_data(i).is_some_and(|m| m.id == c.id));
    if !same {
        model.set_vec(cards);
        return true;
    }
    let mut changed = false;
    for (index, mut card) in cards.into_iter().enumerate() {
        if let Some(old) = model.row_data(index) {
            changed |= crate::model_sync::reuse_nested_model_rc(&old.hints, &mut card.hints);
            changed |= crate::model_sync::reuse_nested_model_rc(&old.options, &mut card.options);
            changed |= crate::model_sync::reuse_nested_model_rc(
                &old.native_metrics,
                &mut card.native_metrics,
            );
            changed |= crate::model_sync::reuse_nested_model_rc(&old.head, &mut card.head);
            changed |=
                crate::model_sync::reuse_nested_model_rc(&old.first_row, &mut card.first_row);
            if old != card {
                model.set_row_data(index, card);
                changed = true;
            }
        }
    }
    changed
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
    if app.pane_state.borrow().len() < 2 || !app.engine.borrow().all_hosts() {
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
    row_owner(engine, id, row).is_some()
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

/// A read-only page needs no journal or submit route. With a colliding ID
/// it can still have an isolated loopback URL. Never install a form bridge
/// unless the engine's submit and journal APIs agree about the owner.
pub(crate) fn page_context(engine: &Engine, id: &str, row: &Value) -> Option<FormContext> {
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
