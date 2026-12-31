//! Living Canvas editing, revision history, unified diff, steering, and export actions.

use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use clarp_core::org_client::OrgKey;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use slint::ComponentHandle;

use crate::{
    App, AppWindow, ArtifactPanelBridge, PanelDiffLine, PanelVersionItem,
};

use super::pdf::sanitize_path_part;
use super::*;

// A single FIFO bounds all documents together, including saves on one large
// document. Count tiny revisions too. The active source remains usable even
// when it is too large for history.
pub(super) const HISTORY_BYTES: usize = 16 * 1024 * 1024;
pub(super) const HISTORY_COUNT: usize = 64;

// A diff is replaced as a unit. Share the already projected rows with Find
// so opening it never has to walk a Slint model on the window thread.
pub(super) struct DiffRows(pub Arc<Vec<PanelDiffLine>>);

impl Model for DiffRows {
    type Data = PanelDiffLine;

    fn row_count(&self) -> usize {
        self.0.len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.0.get(row).cloned()
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CanvasKey {
    // Fixed size, unambiguous even for IDs containing punctuation. Never use
    // a Host URL or a session name as part of a materialized file path.
    pub scope: String,
    pub pairing: Option<clarp_engine::MediaPairing>,
}

impl CanvasKey {
    pub fn local() -> Self {
        Self {
            scope: uuid::Uuid::new_v4().to_string(),
            pairing: None,
        }
    }

    pub fn scoped(fields: &[&str], pairing: Option<clarp_engine::MediaPairing>) -> Self {
        let scope =
            clarp_core::artifact_summary::sha256_hex(&serde_json::to_string(fields).unwrap());
        Self { scope, pairing }
    }
}

pub(super) struct Snapshot {
    key: CanvasKey,
    // None is a manual save. Host versions keep their JSON type.
    pub marker: Option<String>,
    pub number: usize,
    pub text: SharedString,
    pub html: bool,
    label: String,
    summary: String,
    stamp: String,
}

impl Snapshot {
    fn bytes(&self) -> usize {
        self.key.scope.capacity()
            + self.marker.as_ref().map_or(0, String::capacity)
            + self.text.len()
            + self.label.capacity()
            + self.summary.capacity()
            + self.stamp.capacity()
    }
}

#[derive(Default)]
pub(super) struct History {
    entries: VecDeque<Rc<Snapshot>>,
    pub bytes: usize,
}

pub(super) enum VersionChange {
    Ignore,
    Dirty,
    Show(usize, Rc<Snapshot>),
}

impl History {
    pub fn select(&self, key: &CanvasKey, active: i32, index: i32, dirty: bool) -> VersionChange {
        if index == active || index < 0 {
            return VersionChange::Ignore;
        }
        let idx = index as usize;
        let Some(target) = self.entries.iter().filter(|r| r.key == *key).nth(idx) else {
            return VersionChange::Ignore;
        };
        if dirty {
            return VersionChange::Dirty;
        }
        VersionChange::Show(idx, target.clone())
    }

    pub fn versions(&self, key: &CanvasKey) -> Vec<Rc<Snapshot>> {
        self.entries
            .iter()
            .filter(|r| r.key == *key)
            .cloned()
            .collect()
    }

    pub fn record(
        &mut self,
        key: &CanvasKey,
        marker: Option<String>,
        text: SharedString,
        html: bool,
    ) -> Option<usize> {
        let last = self.entries.iter().rev().find(|r| r.key == *key);
        if marker.is_some()
            && let Some(last) = last
            && last.marker == marker
            && last.text == text
            && last.html == html
        {
            return Some(last.number);
        }
        let number = last.map_or(1, |r| r.number + 1);
        let summary = if marker.is_none() {
            // i18n: Canvas revision history, manually edited version
            clarp_core::tr!("Edited")
        } else if number == 1 {
            // i18n: Canvas revision history, initial version
            clarp_core::tr!("Original")
        } else {
            // i18n: Canvas revision history, updated version
            clarp_core::tr!("Updated")
        };
        let revision = Snapshot {
            key: key.clone(),
            marker,
            number,
            text,
            html,
            label: format!("v{number}"),
            summary,
            stamp: chrono::Local::now().format("%H:%M").to_string(),
        };
        let bytes = revision.bytes();
        if bytes > HISTORY_BYTES {
            // Do not present an older revision as the current document.
            self.entries.retain(|r| r.key != *key);
            self.bytes = self.entries.iter().map(|r| r.bytes()).sum();
            return None;
        }
        while self.entries.len() >= HISTORY_COUNT || self.bytes + bytes > HISTORY_BYTES {
            self.bytes -= self.entries.pop_front().unwrap().bytes();
        }
        self.bytes += bytes;
        self.entries.push_back(Rc::new(revision));
        Some(number)
    }
}

pub(super) fn clear_canvas_versions(bridge: &ArtifactPanelBridge<'_>) {
    CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().take());
    viewer::clear_binding();
    clear_version_models(bridge);
}

fn clear_version_models(bridge: &ArtifactPanelBridge<'_>) {
    crate::model_sync::clear_model_rc(&bridge.get_versions(), |m| bridge.set_versions(m));
    crate::model_sync::clear_model_rc(&bridge.get_version_diff_lines(), |m| {
        bridge.set_version_diff_lines(m)
    });
    if bridge.get_version_count() != 0 {
        bridge.set_version_count(0);
    }
    if bridge.get_active_version_index() != 0 {
        bridge.set_active_version_index(0);
    }
    if !bridge.get_version_label().is_empty() {
        bridge.set_version_label(SharedString::new());
    }
    if !bridge.get_version_diff_stats().is_empty() {
        bridge.set_version_diff_stats(SharedString::new());
    }
}

pub(super) fn init_canvas_content(
    bridge: &ArtifactPanelBridge<'_>,
    key: CanvasKey,
    marker: String,
    html: bool,
) -> Option<usize> {
    let text = bridge.get_source_text();
    // Revise is available for read-only reports too. Only Edit needs write access.
    bridge.set_editable(!text.is_empty());
    bridge.set_editing(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(text.clone());
    bridge.set_cursor_offset(0);
    if CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().replace(key.clone())).as_ref() != Some(&key) {
        bridge.set_steer_instruction(SharedString::new());
    }
    if text.is_empty() {
        clear_version_models(bridge);
        return None;
    }
    let number = CANVAS_REVISIONS.with(|m| m.borrow_mut().record(&key, Some(marker), text, html));
    sync_version_bridge(bridge, &key, usize::MAX, None);
    number
}

fn sync_version_bridge(
    bridge: &ArtifactPanelBridge<'_>,
    canvas_key: &CanvasKey,
    active_idx: usize,
    unsaved_draft: Option<&str>,
) {
    let history = CANVAS_REVISIONS.with(|m| m.borrow().versions(canvas_key));
    if history.is_empty() {
        clear_version_models(bridge);
        return;
    }
    let idx = active_idx.min(history.len() - 1);
    let items: Vec<PanelVersionItem> = history
        .iter()
        .enumerate()
        .map(|(i, rev)| PanelVersionItem {
            index: i as i32,
            label: rev.label.clone().into(),
            summary: rev.summary.clone().into(),
            stamp: rev.stamp.clone().into(),
            active: i == idx,
        })
        .collect();
    let count = history.len() as i32;
    let label = if count > 1 {
        format!("{} / {}", history[idx].label, history.last().unwrap().number)
    } else {
        history[idx].label.clone()
    };
    crate::model_sync::sync_model_rc(&bridge.get_versions(), items, |m| bridge.set_versions(m));
    bridge.set_version_count(count);
    bridge.set_active_version_index(idx as i32);
    bridge.set_version_label(label.into());

    // Diff either unsaved edits against the active revision, or the active revision against its predecessor.
    let (diff_lines, stats) = if let Some(draft) = unsaved_draft {
        let base = &history[idx];
        let (lines, add, del) = compute_unified_diff(&base.text, draft);
        let stats = if add == 0 && del == 0 {
            String::new()
        } else {
            format!("{} › Unsaved, +{add} −{del}", base.label)
        };
        (lines, stats)
    } else if idx > 0 {
        let prev = &history[idx - 1];
        let cur = &history[idx];
        let (lines, add, del) = compute_unified_diff(&prev.text, &cur.text);
        let stats = if add == 0 && del == 0 {
            format!("{} › {}, no changes", prev.label, cur.label)
        } else {
            format!("{} › {}, +{add} −{del}", prev.label, cur.label)
        };
        (lines, stats)
    } else {
        (Vec::new(), String::new())
    };
    let slint_lines: Vec<PanelDiffLine> = diff_lines
        .into_iter()
        .map(|l| PanelDiffLine {
            kind: l.kind.into(),
            line_no: l.line_no.into(),
            text: l.text.into(),
        })
        .collect();
    if !slint_lines.is_empty() {
        bridge.set_version_diff_lines(slint::ModelRc::new(DiffRows(Arc::new(slint_lines))));
    } else if bridge.get_version_diff_lines().row_count() != 0 {
        bridge.set_version_diff_lines(slint::ModelRc::default());
    }
    bridge.set_version_diff_stats(stats.into());
}

pub(super) fn toggle_canvas_edit(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_editable() || bridge.get_read_only() {
        return;
    }
    let next = !bridge.get_editing();
    bridge.set_editing(next);
    if next {
        bridge.set_tab("source".into());
    }
    sync_webview(app, window);
}

pub(super) fn on_canvas_edit_changed(window: &AppWindow, text: &str) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_editable() || bridge.get_read_only() {
        return;
    }
    let dirty = text != bridge.get_source_text().as_str();
    bridge.set_dirty(dirty);
    if let Some(key) = CURRENT_CANVAS_KEY.with(|k| k.borrow().clone()) {
        let idx = bridge.get_active_version_index().max(0) as usize;
        sync_version_bridge(&bridge, &key, idx, dirty.then_some(text));
    }
    super::reader::sync(&bridge);
}

/// The text of a document as the panel draws it. One of an organization can
/// name pictures that are kept there.
pub(super) fn text_blocks(text: &str, html: bool, org: Option<&OrgKey>) -> Vec<MessageBlock> {
    let markdown: std::borrow::Cow<'_, str> =
        if html { crate::updates_view::html_markdown(text).into() } else { text.into() };
    let blocks = clarp_engine::blocks::blocks(&markdown);
    crate::view::coalesce_plain_prose(if let Some(org) = org {
        crate::org_view::document_blocks(org, &blocks)
    } else {
        blocks.iter().map(|b| crate::view::message_block(b, false)).collect()
    })
}

/// Whether the panel shows what was last put there: no earlier version, and
/// nothing the user edits or has saved over it.
pub(super) fn shows_newest(bridge: &ArtifactPanelBridge<'_>, key: &CanvasKey) -> bool {
    let versions = CANVAS_REVISIONS.with_borrow(|history| history.versions(key));
    let after = bridge.get_active_version_index() + 1;
    !bridge.get_dirty()
        && !bridge.get_editing()
        && versions.last().is_none_or(|last| last.marker.is_some() && after == versions.len() as i32)
}

/// Lists a new version and leaves the one that is read, and its draft, alone.
pub(super) fn add_version(bridge: &ArtifactPanelBridge<'_>, key: &CanvasKey, text: SharedString, html: bool) {
    let numbers = || CANVAS_REVISIONS.with_borrow(|history| history.versions(key).iter().map(|v| v.number).collect::<Vec<_>>());
    let read = usize::try_from(bridge.get_active_version_index()).ok().and_then(|index| numbers().get(index).copied());
    CANVAS_REVISIONS.with_borrow_mut(|history| history.record(key, Some(String::new()), text, html));
    let index = numbers().iter().position(|number| Some(*number) == read).unwrap_or(0);
    let draft = bridge.get_dirty().then(|| bridge.get_edit_text());
    sync_version_bridge(bridge, key, index, draft.as_deref());
}

fn apply_canvas_text_to_view(window: &AppWindow, text: SharedString, html: bool, live: bool) {
    let bridge = window.global::<ArtifactPanelBridge>();
    super::external::retire();
    super::reader::reset(&bridge);
    bridge.set_source_text(text.clone());
    bridge.set_copy_text(text.clone());
    bridge.set_edit_text(text.clone());
    bridge.set_dirty(false);
    CURRENT_MESSAGE.with(|m| {
        if let Some(ctx) = m.borrow_mut().as_mut() {
            ctx.markdown = text.to_string();
        }
    });
    let mode = bridge.get_mode();
    if mode == "report" {
        if live {
            // The original projection can contain extra sources or sanitized
            // markup. Snapshot models must never mutate this shared model.
            bridge.set_blocks(window.global::<crate::ReportBridge>().get_blocks());
            return;
        }
        let blocks = text_blocks(&text, html, super::document_org(window).as_ref());
        bridge.set_blocks(slint::ModelRc::new(slint::VecModel::from(blocks)));
    } else if mode == "code" {
        let mut block = bridge.get_code_block();
        block.text = text;
        bridge.set_code_block(block);
    }
}

pub(super) fn save_canvas_edit(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_editable() || bridge.get_read_only() || !bridge.get_dirty() {
        return;
    }
    let Some(key) = CURRENT_CANVAS_KEY.with(|k| k.borrow().clone()) else {
        return;
    };
    let draft = bridge.get_edit_text();
    let number = CANVAS_REVISIONS.with(|m| m.borrow_mut().record(&key, None, draft.clone(), false));
    viewer::select_snapshot(app, window, None, false);
    apply_canvas_text_to_view(window, draft, false, false);
    sync_version_bridge(&bridge, &key, usize::MAX, None);
    sync_webview(app, window);
    let confirmation = match number {
        // i18n: Canvas revision history, confirmation of a saved revision
        Some(n) => clarp_core::tr!("Saved {}", format!("v{n}")),
        // i18n: Canvas edit larger than the history cache
        None => clarp_core::tr!("Changes applied without version history"),
    };
    show_save_toast(window, &confirmation);
}

pub(super) fn revert_canvas_edit(window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_dirty(false);
    bridge.set_edit_text(bridge.get_source_text());
    if let Some(key) = CURRENT_CANVAS_KEY.with(|k| k.borrow().clone()) {
        let idx = bridge.get_active_version_index().max(0) as usize;
        sync_version_bridge(&bridge, &key, idx, None);
    }
    super::reader::sync(&bridge);
}

pub(super) fn select_canvas_version(app: &App, window: &AppWindow, idx: i32) {
    let Some(key) = CURRENT_CANVAS_KEY.with(|k| k.borrow().clone()) else {
        return;
    };
    let bridge = window.global::<ArtifactPanelBridge>();
    if idx >= bridge.get_version_count() {
        return;
    }
    let target = CANVAS_REVISIONS.with(|m| {
        m.borrow().select(&key, bridge.get_active_version_index(), idx, bridge.get_dirty())
    });
    let (idx, target) = match target {
        VersionChange::Ignore => return,
        VersionChange::Dirty => {
            // i18n: keep unsaved edits until the user chooses Save or Revert
            show_save_toast(window, &clarp_core::tr!("Save or revert edits before switching versions."));
            return;
        }
        VersionChange::Show(idx, target) => (idx, target),
    };
    let live = viewer::select_snapshot(app, window, Some(target.number), target.html);
    apply_canvas_text_to_view(window, target.text.clone(), target.html, live);
    sync_version_bridge(&window.global::<ArtifactPanelBridge>(), &key, idx, None);
    sync_webview(app, window);
}

pub(super) fn step_canvas_version(app: &App, window: &AppWindow, delta: i32) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if let Some(next) = bridge.get_active_version_index().checked_add(delta) {
        select_canvas_version(app, window, next);
    }
}

pub(super) fn steer_canvas(app: &Rc<App>, window: &AppWindow, instruction: &str, send_now: bool) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let title = bridge.get_title().to_string();
    let current_text = bridge.get_edit_text();
    let offset = bridge.get_cursor_offset().max(0) as usize;
    let excerpt = if offset > 0 || bridge.get_editing() || bridge.get_tab() == "source" {
        excerpt_around_offset(&current_text, offset)
    } else {
        String::new()
    };
    let prompt = format_steer_prompt(&title, &excerpt, instruction);
    let action = if send_now && !instruction.trim().is_empty() {
        Request::Revise
    } else {
        Request::Draft
    };
    request(app, window, action, prompt);
}

enum Request {
    Revise,
    Draft,
    Audio,
}

fn request(app: &Rc<App>, window: &AppWindow, action: Request, prompt: String) {
    let recipient = viewer::recipient(&app.engine.borrow());
    match recipient {
        None => recipient_unavailable(window),
        Some(viewer::Recipient::Source(session)) => dispatch(app, window, &session, action, &prompt),
        Some(viewer::Recipient::Proposed(session, key)) => {
            let destination = {
                let engine = app.engine.borrow();
                if clarp_core::all_hosts::is_peer_session(&session) {
                    session.clone()
                } else {
                    let host = if engine.server_id().is_empty() {
                        engine.base_url()
                    } else {
                        engine.server_id()
                    };
                    format!("{session} ({host})")
                }
            };
            let (title, verb) = match action {
                // i18n: confirm the recipient of a standalone document request
                Request::Draft => (clarp_core::tr!("Add to composer?"), clarp_core::tr!("Add")),
                // i18n: Canvas confirmation title and button to send a revision request.
                Request::Revise => (clarp_core::tr!("Send revision request?"), clarp_core::tr!("Send")),
                // i18n: Canvas confirmation title and button to request an audio overview.
                Request::Audio => (clarp_core::tr!("Request audio overview?"), clarp_core::tr!("Send")),
            };
            crate::look::confirm_callback(
                app, window, title, destination, verb, true, move |app, window| {
                    let current = viewer::recipient(&app.engine.borrow());
                    if current == Some(viewer::Recipient::Proposed(session.clone(), key)) {
                        dispatch(app, window, &session, action, &prompt);
                    } else {
                        recipient_unavailable(window);
                    }
                },
            );
        }
    }
}

fn dispatch(app: &Rc<App>, window: &AppWindow, session: &str, action: Request, prompt: &str) {
    let confirmation = match action {
        Request::Draft => {
            // Opening a split focuses the artifact pane. Only the source
            // chat can own this draft, even if it has no visible pane.
            let previous = app.engine.borrow().draft(&ChatKey::Agent(Session::new(session)));
            let text = if previous.is_empty() {
                prompt.to_owned()
            } else {
                format!("{previous}\n\n{prompt}")
            };
            let pane = app.pane_state.borrow().iter()
                .find(|pane| pane.session == session)
                .map(|pane| pane.id.clone());
            if let Some(pane) = pane {
                app.set_draft_at(&pane, &text, text.len());
                app.engine.borrow_mut().with_panes(|p| p.focus_pane(&pane));
                app.focus_composer();
            } else {
                app.engine.borrow_mut().set_draft(&ChatKey::Agent(Session::new(session)), &text);
            }
            // i18n: the source chat whose composer received this request
            clarp_core::tr!("Added to composer for {}", session)
        }
        Request::Revise | Request::Audio => {
            app.engine.borrow_mut().send_to(&Session::new(session), prompt, true);
            if matches!(action, Request::Audio) {
                // i18n: Canvas actions, confirmation that an audio summary was requested
                clarp_core::tr!("Requested audio overview")
            } else {
                // i18n: Canvas actions, confirmation that the agent received a request to revise the content
                clarp_core::tr!("Sent revision request")
            }
        }
    };
    if !matches!(action, Request::Audio) {
        window.global::<ArtifactPanelBridge>().set_steer_instruction(SharedString::new());
    }
    crate::pump_now(app);
    show_save_toast(window, &confirmation);
}

pub(super) fn run_export_action(app: &Rc<App>, window: &AppWindow, action: &str) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let title = bridge.get_title();
    let raw = bridge.get_export_text();
    match action {
        "copy" => {
            if !raw.is_empty() {
                if let Err(err) = crate::platform::clipboard::copy(&raw) {
                    app.engine
                        .borrow_mut()
                        // i18n: Canvas actions, error on copying the document, the value describes the clipboard problem
                        .report_error(&clarp_core::tr!("Could not copy: {}", err));
                } else {
                    // i18n: Canvas actions, confirmation that the content was copied
                    show_save_toast(window, &clarp_core::tr!("Copied"));
                }
            }
        }
        "save-md" => {
            if raw.is_empty() {
                return;
            }
            let stem = sanitize_path_part(if title.is_empty() { "artifact" } else { &title });
            let filename = if stem.ends_with(".md") {
                stem
            } else {
                format!("{stem}.md")
            };
            match crate::artifacts_view::save_new_file(&filename, raw.as_bytes()) {
                // i18n: Canvas actions, confirmation after exporting the original content, the value is the filename
                Ok(name) => show_save_toast(window, &clarp_core::tr!("Saved {}", name)),
                Err(err) => app.engine.borrow_mut().report_error(
                    // i18n: Canvas actions, the file could not be saved; the value is the reason
                    &clarp_core::tr!("Export failed: {}", err),
                ),
            }
        }
        "save-html" => {
            if raw.is_empty() {
                return;
            }
            let stem = sanitize_path_part(if title.is_empty() { "artifact" } else { &title });
            let filename = if stem.ends_with(".html") {
                stem
            } else {
                format!("{stem}.html")
            };
            let html_doc = clarp_presenter::artifact_panel::format_html_export_doc(&title, &raw);
            match crate::artifacts_view::save_new_file(&filename, html_doc.as_bytes()) {
                // i18n: Canvas actions, confirmation after exporting HTML, the value is the filename
                Ok(name) => show_save_toast(window, &clarp_core::tr!("Saved {}", name)),
                Err(err) => app.engine.borrow_mut().report_error(
                    // i18n: Canvas actions, the file could not be saved; the value is the reason
                    &clarp_core::tr!("Export failed: {}", err),
                ),
            }
        }
        "download-original" if bridge.get_can_save_file() => {
            let id = super::CURRENT_ID.with_borrow(Clone::clone);
            if super::viewer::artifact_current(app, &id) {
                crate::artifacts_view::save_artifact_file(app, &id);
            }
        }
        "browser" => { open_panel_browser(app, window); }
        "external" => super::external::open_external(app, window),
        "save-artifact" => save_current_message_as_artifact(app, window),
        "audio-overview" => {
            let label = if title.is_empty() { "this artifact" } else { &title };
            let prompt = format!(
                "Create a concise spoken Audio Overview summarizing \"{label}\". Highlight the key takeaways, decisions, and open questions in a clear conversational script, and generate an audio artifact if audio synthesis is available."
            );
            request(app, window, Request::Audio, prompt);
        }
        _ => {}
    }
}

