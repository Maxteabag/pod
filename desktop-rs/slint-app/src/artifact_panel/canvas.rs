//! Writing in a document, steering the agent that made it, and export actions.

use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use clarp_core::org_client::OrgKey;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::{App, AppWindow, ArtifactPanelBridge};

use super::pdf::sanitize_path_part;
use super::*;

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

pub(super) fn clear_canvas() {
    CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().take());
    viewer::clear_binding();
}

pub(super) fn init_canvas_content(bridge: &ArtifactPanelBridge<'_>, key: CanvasKey) {
    let text = bridge.get_source_text();
    // Revise is available for read-only reports too. Only Edit needs write access.
    bridge.set_editable(!text.is_empty());
    bridge.set_editing(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(text);
    bridge.set_cursor_offset(0);
    if CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().replace(key.clone())).as_ref() != Some(&key) {
        bridge.set_steer_instruction(SharedString::new());
    }
}

pub(super) fn toggle_canvas_edit(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_editable() || bridge.get_read_only() {
        return;
    }
    if bridge.get_editing() {
        return stop_editing(app, window);
    }
    // The version that is on its way would take the place of what is written.
    if history::is_busy() {
        return history::write_soon();
    }
    bridge.set_editing(true);
    bridge.set_tab("source".into());
    history::begins_to_write(app, window);
    sync_webview(app, window);
}

/// What was written stays, until it is saved or dropped. Without a word of
/// it, the person reads what the artifact says by now.
pub(super) fn stop_editing(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_editing(false);
    if !bridge.get_dirty() {
        crate::updates_view::refresh_mounted_report(app, window);
    }
    history::stops_writing(app, window);
    window.invoke_focus_artifact_panel();
    sync_webview(app, window);
}

pub(super) fn on_canvas_edit_changed(app: &App, window: &AppWindow, text: &str) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_editable() || bridge.get_read_only() {
        return;
    }
    let dirty = text != bridge.get_source_text().as_str();
    bridge.set_dirty(dirty);
    if dirty {
        bridge.set_saved_artifact(false);
    }
    history::written(app, window);
    differences::show(app, window);
    super::reader::sync(&bridge);
}

/// The text of a document as the panel draws it. One of an organization can
/// name pictures that are kept there.
pub(crate) fn text_blocks(text: &str, html: bool, org: Option<&OrgKey>) -> Vec<MessageBlock> {
    let markdown: std::borrow::Cow<'_, str> =
        if html { crate::updates_view::html_markdown(text).into() } else { text.into() };
    let blocks = clarp_engine::blocks::blocks(&markdown);
    crate::view::coalesce_plain_prose(if let Some(org) = org {
        crate::org_view::document_blocks(org, &blocks)
    } else {
        blocks.iter().map(|b| crate::view::message_block(b, false)).collect()
    })
}

/// What was written was kept, so it is what the panel shows.
pub(super) fn take_draft(window: &AppWindow) {
    let text = window.global::<ArtifactPanelBridge>().get_edit_text();
    take_text(window, text);
}

/// The same for words that were kept while the person may have gone on.
pub(super) fn take_text(window: &AppWindow, text: SharedString) {
    let bridge = window.global::<ArtifactPanelBridge>();
    super::external::retire();
    super::reader::reset(&bridge);
    bridge.set_dirty(bridge.get_edit_text() != text);
    bridge.set_source_text(text.clone());
    bridge.set_copy_text(text.clone());
    CURRENT_MESSAGE.with(|m| {
        if let Some(ctx) = m.borrow_mut().as_mut() {
            ctx.markdown = text.to_string();
        }
    });
    if bridge.get_mode() == "report" {
        let blocks = text_blocks(&text, false, super::document_org(window).as_ref());
        bridge.set_blocks(slint::ModelRc::new(slint::VecModel::from(blocks)));
    }
}

/// There is something to save. An artifact without a word in it could not be
/// written in again.
pub(super) fn can_save(bridge: &ArtifactPanelBridge<'_>) -> bool {
    bridge.get_editable() && !bridge.get_read_only() && bridge.get_dirty() && bridge.get_can_save_edit() && !bridge.get_edit_text().is_empty()
}

/// A piece of a message, which is on the panel by itself. Nobody keeps it.
pub(super) fn is_block(bridge: &ArtifactPanelBridge<'_>) -> bool {
    matches!(bridge.get_mode().as_str(), "code" | "table")
}

/// What was written in it holds for as long as it is on the panel.
fn keep_block(window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_editing(false);
    take_draft(window);
    let text = bridge.get_source_text();
    let mut block = bridge.get_code_block();
    if bridge.get_mode() == "code" {
        block.text = text;
    } else if let Some(table) = text_blocks(&text, false, None).into_iter().find(|block| block.kind == "table") {
        // What is no table any more is drawn as the last one.
        let (head, body) = crate::block_view::table(&table);
        bridge.set_table_head(head);
        bridge.set_table_body(slint::ModelRc::new(slint::VecModel::from(body)));
        block = table;
    }
    bridge.set_code_block(block);
    if bridge.get_tab() == "diff" {
        // There is nothing left to compare it with.
        differences::toggle(window);
    }
    // i18n: Canvas edit of a code sample or a table out of a message: it holds on the panel, and no version of it is kept
    show_save_toast(window, &clarp_core::tr!("Changes applied without version history"));
}

pub(super) fn save_canvas_edit(app: &Rc<App>, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !can_save(&bridge) {
        return;
    }
    if is_block(&bridge) {
        keep_block(window);
        history::written(app, window);
        differences::show(app, window);
        window.invoke_focus_artifact_panel();
    } else if bridge.get_can_save_artifact() {
        if !answers::may_send(app, window) {
            return;
        }
        // What an agent said stays as it was said.
        bridge.set_editing(false);
        answers::save_current(app, window);
        window.invoke_focus_artifact_panel();
    } else {
        history::save(app, window);
    }
    sync_webview(app, window);
}

/// What was written before is there again.
pub(super) fn put_draft(window: &AppWindow, text: SharedString) {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_edit_text(text);
    bridge.set_dirty(true);
    super::reader::sync(&bridge);
}

/// Takes what was written away from the panel.
pub(super) fn drop_draft(window: &AppWindow) -> SharedString {
    let bridge = window.global::<ArtifactPanelBridge>();
    let text = bridge.get_edit_text();
    bridge.set_dirty(false);
    bridge.set_edit_text(bridge.get_source_text());
    if bridge.get_tab() == "diff" && !bridge.get_version_older() {
        // There is nothing left to compare it with.
        differences::toggle(window);
    }
    text
}

pub(super) fn revert_canvas_edit(app: &App, window: &AppWindow) {
    let text = drop_draft(window);
    history::reverted(app, window, text);
    super::reader::sync(&window.global::<ArtifactPanelBridge>());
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
        "save-artifact" => answers::save_current(app, window),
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

