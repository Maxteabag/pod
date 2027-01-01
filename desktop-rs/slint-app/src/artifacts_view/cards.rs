//! An artifact as its card shows it: what the presenter made of it, how its
//! player and its last action stand, and its keys.

use clarp_core::chat_key::names_shared;
use clarp_core::tr;
use clarp_engine::Engine;
use clarp_presenter::artifacts::{self as presenter, CardHintInput, clock_now, is_report};
use clarp_presenter::sharing::Say;
use serde_json::Value;
use slint::Model;

use super::actions::Question;
use super::browser::opens_in_browser;
use super::{ARMED_DELETE, html_preview, posters, sync_clock};
use crate::share_view::Signs;
use crate::{App, ArtifactItem, ArtifactOption, CardHint, org_view};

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
    /// Who else can read them.
    pub signs: &'a Signs<'a>,
    /// Each of them can have the keyboard, and not only the one at `cursor`.
    pub apart: bool,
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
            let (ticks, hints) = follow_player(model, &overrides);
            clock |= ticks;
            hints_changed |= hints;
        }
        pane.has_clock_artifact = clock;
    }
    for model in org_view::cards::models() {
        follow_player(&model, &overrides);
    }
    sync_clock(app);
    if hints_changed && let Some(window) = crate::window() {
        crate::commands::show_hints(app, &window);
    }
}

/// Brings the audio cards of `model` up to date with the player: whether one
/// of its cards shows how the time goes by, and whether the keys of the
/// selected one changed.
fn follow_player(model: &slint::VecModel<ArtifactItem>, overrides: &crate::keymap::Overrides) -> (bool, bool) {
    let (mut clock, mut hints_changed) = (false, false);
    for (index, mut item) in model.iter().enumerate() {
        clock |= item.kind == "countdown" || item.handoff_active;
        if item.kind != "audio" || item.player_key.is_empty() { continue; }
        let old = item.clone();
        media_fields(&mut item);
        clock |= item.media_started >= 0;
        if old.action != item.action {
            item.hints = slint::ModelRc::new(slint::VecModel::from(card_hints(&item, overrides)));
            hints_changed |= item.selected;
        }
        if item != old {
            model.set_row_data(index, item);
        }
    }
    (clock, hints_changed)
}

/// Makes the cards of artifacts in which nobody chooses or writes anything.
/// `cursor`: where the keyboard is among them. Without it each can have it.
pub(crate) fn plain_cards<'a>(app: &'a App, engine: &'a Engine, cursor: Option<&'a str>) -> impl Fn(&[Value]) -> Vec<ArtifactItem> + 'a {
    use std::collections::{HashMap, HashSet};
    let overrides = crate::commands::overrides_of(engine);
    let signs = Signs::new(app);
    move |things| {
        let state = CardState {
            cursor: cursor.unwrap_or_default(), choices: &HashMap::new(), drafts: &HashMap::new(), editing: "", seen_pending: &HashSet::new(),
            signs: &signs, apart: cursor.is_none(),
        };
        things.iter().map(|thing| card_with_overrides(thing, engine, &state, &overrides)).collect()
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
    if names_shared(&item.id) {
        item.kept = true;
        item.newer = artifact[crate::people_view::rows::NEWER] == true;
        if artifact[crate::people_view::rows::CLOSED] == true {
            item.action = Default::default();
        }
    }
    // What asks its owner something is for nobody else.
    if !matches!(item.kind.as_str(), "decision" | "question") {
        let mark = state.signs.of(artifact);
        item.shared_room = state.signs.room || mark.is_some();
        let mark = mark.unwrap_or_default();
        (item.shared, item.shared_words) = (mark.label.into(), mark.words.into());
        // That is a longer search, and only its key hint says it.
        item.share_hint = match (item.selected || state.apart).then(|| state.signs.say(&item.id)) {
            // i18n: key hint on a selected card: opens the sheet where you say who can read it (verb)
            Some(Say::Decide) => tr!("button" => "Share"),
            // i18n: key hint on a selected card of something from a chat with a teammate: opens the sheet where you give others a copy of it (verb)
            Some(Say::Copy) => tr!("Share a copy"),
            _ => String::new(),
        }
        .into();
    }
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

pub(super) fn card_key(action: &str, overrides: &crate::keymap::Overrides) -> String {
    let default = match action {
        "artifact-open" => "O",
        "artifact-expand" => "Shift+O",
        "artifact-discard" => "Del",
        "artifact-back" => "Left",
        "artifact-forward" => "Right",
        "artifact-stop" => "S",
        "newer-version" => "U",
        "share-artifact" => "Shift+S",
        _ => "",
    };
    crate::keymap::shown_or("pane", action, overrides, default)
}

fn card_hints(item: &ArtifactItem, overrides: &crate::keymap::Overrides) -> Vec<CardHint> {
    let armed_delete = ARMED_DELETE.with_borrow(|a| a.armed(&item.id));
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
        .filter(|h| !item.kept || h.action != "discard")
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
    if item.newer {
        hints.push(CardHint {
            key: card_key("newer-version", overrides).into(),
            // i18n: key hint on the card of a recording that plays while a newer version of it came: goes on in the new version (noun, short: five hints share a line)
            label: tr!("New version").into(),
            action: "newer".into(),
            chosen: false,
        });
    }
    if !item.share_hint.is_empty() {
        hints.push(CardHint {
            key: card_key("share-artifact", overrides).into(),
            label: item.share_hint.clone(),
            action: "share".into(),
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
