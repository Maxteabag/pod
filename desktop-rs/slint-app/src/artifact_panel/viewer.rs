use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::panel_webview::{self, PreviewBounds};
use crate::{App, AppWindow, ArtifactPanelBridge, MessageBlock, TableRow};
use super::canvas::{clear_canvas_versions, init_canvas_content};
use super::citations::sync_aux_tabs;
use super::pdf::{open_image_file, open_pdf, show_inline_summary};
use super::{
    CURRENT_CLEAN_TEXT, CURRENT_CANVAS_KEY, CURRENT_DRAFT_TEXT, CURRENT_EXTERNAL_PATH,
    CURRENT_ID, CURRENT_IS_HTML, CURRENT_MESSAGE, LIST_FINGERPRINT, LIST_IDS, LIST_SESSION,
    MessageContext, PANEL_BOUNDS, PINNED_SOURCES, PanelRoute, clear_pdf_bridge, is_pdf_artifact,
    panel_route_for_artifact, schedule_bounds_settle, sync_chat_artifacts, sync_webview,
};

/// Toggles the right-hand Artifacts panel from the NavRail button.
pub fn toggle(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_open() {
        close(app, window);
    } else {
        let session = app.active_session();
        show_list(app, window, &session);
    }
}

/// Opens the chat's Artifacts list in the right-hand side panel (or toggles it
/// closed if already open showing the list for the same session).
pub fn open_list(app: &App, window: &AppWindow, session: &str) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let same = LIST_SESSION.with(|s| s.borrow().as_str() == session);
    if bridge.get_open() && bridge.get_mode() == "list" && same {
        close(app, window);
        return;
    }
    show_list(app, window, session);
}

pub(super) fn show_list(app: &App, window: &AppWindow, session: &str) {
    crate::updates_view::clear_current_report();
    LIST_SESSION.with_borrow_mut(|s| *s = session.to_owned());
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    let name = if session.is_empty() {
        String::new()
    } else {
        app.engine.borrow().chat_name(session)
    };
    let prior_index = window.global::<ArtifactPanelBridge>().get_current_index();
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_aux_tab("canvas".into());
    bridge.set_mode("list".into());
    bridge.set_tab("preview".into());
    bridge.set_editing(false);
    bridge.set_editable(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(SharedString::new());
    clear_canvas_versions(&bridge);
    bridge.set_kind("ARTIFACTS".into());
    // i18n: artifact side panel title when listing a chat's artifacts
    bridge.set_title(clarp_core::tr!("Artifacts").into());
    bridge.set_subtitle(name.into());
    bridge.set_has_source(false);
    bridge.set_source_text(SharedString::new());
    bridge.set_copy_text(SharedString::new());
    bridge.set_browser(false);
    bridge.set_can_open_external(false);
    bridge.set_read_only(false);
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    bridge.set_network_access_info(SharedString::new());
    bridge.set_links(0);
    bridge.set_can_save_artifact(false);
    bridge.set_saved_artifact(false);
    bridge.set_fullscreen(false);
    clear_pdf_bridge(&bridge);
    sync_chat_artifacts(app, window);
    sync_aux_tabs(app, window);
    let total = bridge.get_total_count();
    if total > 0 {
        let initial = if prior_index >= 0 { prior_index.clamp(0, total - 1) } else { 0 };
        bridge.set_selected_index(initial);
    }
    mark_panel_open(app, window);
    window.invoke_focus_artifact_panel();
    sync_webview(app, window);
}

/// Marks the artifact panel open and ensures a first-class Artifact pane exists
/// in the workspace split tree (by default split directly to the right of the
/// pane from which the artifact was opened).
pub(super) fn mark_panel_open(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_mode() != "native_ui" && app.engine.borrow().native_canvas().is_some() {
        app.engine.borrow_mut().close_native_canvas();
        crate::native_ui::clear(window);
    }
    bridge.set_open(true);
    if window.get_surface() == "chats" {
        let (opener, had) = {
            let engine = app.engine.borrow();
            let active = engine.panes().active_pane_id().to_owned();
            let opener = if engine.panes().active_is_artifact() { String::new() } else { active };
            (opener, engine.panes().find_artifact_pane().is_some())
        };
        app.engine.borrow_mut().with_panes(|p| {
            p.open_artifact_pane(&opener);
        });
        if !had {
            let changes = app.engine.borrow_mut().pump();
            if !changes.is_empty() {
                app.refresh_panes(window, &changes);
            }
        }
    }
}

pub(super) fn find_artifact(app: &App, id: &str) -> Option<Value> {
    let engine = app.engine.borrow();
    // Artifact IDs are local to a Host. Resolve chat cards against
    // their qualified session before consulting the merged library.
    let session = app.active_session();
    if let Some(a) = engine.update_artifacts().iter().find(|a|
        a["artifact_id"] == id && a["session"] == session)
    {
        return Some(a.clone());
    }
    if let Some(a) = engine.artifact_by_id(id) {
        return Some(a);
    }
    if session.is_empty() {
        return None;
    }
    engine
        .artifacts_for_session(&session)
        .into_iter()
        .find(|a| a.get("artifact_id").and_then(Value::as_str) == Some(id))
}

pub(crate) fn open_artifact_item(app: &App, window: &AppWindow, id: &str) {
    let Some(artifact) = find_artifact(app, id) else { return };
    open_artifact_row(app, window, id, artifact);
}

pub(super) fn open_list_item(app: &App, window: &AppWindow, id: &str) {
    let row = LIST_SESSION.with_borrow(|session| app.engine.borrow().library_artifact(id, session).cloned());
    if let Some(row) = row {
        open_artifact_row(app, window, id, row);
    }
}

pub(crate) fn open_artifact_row(app: &App, window: &AppWindow, id: &str, artifact: Value) {
    if artifact.get("type").and_then(Value::as_str) == Some("native_ui") {
        crate::updates_view::clear_current_report();
        panel_webview::teardown();
        crate::commands::open_overlay(app, window, "report");
        crate::native_ui::clear(window);
        app.engine.borrow_mut().set_artifact_in_view(None);
        app.engine.borrow_mut().open_native_canvas(&artifact);
        let title = artifact.get("title").and_then(Value::as_str).unwrap_or_default();
        let ui = window.global::<crate::NativeBridge>();
        ui.set_type_name(title.chars().take(120).collect::<String>().into());
        ui.set_type_id(clarp_presenter::dashboards::suggested_type_id(title).into());
        show_report(app, window, id, title, "", "native_ui", false, false, 0, ModelRc::default(), "");
        crate::native_ui::show(app, window);
        return;
    }
    let has_detail = matches!(artifact["type"].as_str(), Some("plan" | "code_change" | "data" | "release"))
        && crate::artifacts_view::row_detail(app, id, &artifact).is_some();
    let session = artifact.get("session").and_then(Value::as_str).unwrap_or_default();
    match panel_route_for_artifact(&artifact, has_detail) {
        PanelRoute::Pdf => open_pdf(app, window, id),
        PanelRoute::ImageFile => open_image_file(app, window, id),
        PanelRoute::Report => crate::updates_view::open_report(app, window, id, session),
        PanelRoute::Summary => show_inline_summary(app, window, &artifact),
    }
}

pub(super) fn step_item(app: &App, window: &AppWindow, delta: i32) {
    let ids = LIST_IDS.with(|l| l.borrow().clone());
    if ids.is_empty() {
        return;
    }
    let bridge = window.global::<ArtifactPanelBridge>();
    let cur = bridge.get_current_index();
    let next = if cur < 0 {
        0
    } else {
        (cur + delta).rem_euclid(ids.len() as i32)
    };
    if let Some(id) = ids.get(next as usize) {
        open_list_item(app, window, id);
    }
}

/// Displays a report / document / plan / research / HTML summary in the
/// right-hand slide-in side panel.
#[allow(clippy::too_many_arguments)]
pub fn show_report(
    app: &App,
    window: &AppWindow,
    artifact_id: &str,
    title: &str,
    summary: &str,
    kind: &str,
    html: bool,
    browser: bool,
    links: i32,
    blocks: ModelRc<MessageBlock>,
    raw_source: &str,
) {
    CURRENT_ID.with(|c| *c.borrow_mut() = artifact_id.to_owned());
    CURRENT_IS_HTML.with(|h| h.set(html));
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
    let is_message = kind.eq_ignore_ascii_case("message");
    if !is_message {
        CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    }
    let native = kind == "native_ui";
    let artifact = if native || artifact_id.is_empty() {
        None
    } else if crate::updates_view::current_report() == artifact_id {
        crate::updates_view::current_report_row(app, artifact_id)
    } else {
        find_artifact(app, artifact_id)
    };
    let is_read_only = html
        || artifact.as_ref().is_some_and(|a| {
            clarp_presenter::artifacts::is_report(a)
                || a.get("type").and_then(Value::as_str) == Some("html_form")
        });
    let network_access_info = artifact
        .as_ref()
        .and_then(|a| a.get("connect_origins"))
        .map(crate::form_server::validated_origins)
        .filter(|origins| !origins.is_empty())
        .map(|origins| origins.join(", "))
        .unwrap_or_default();
    let badge = if !kind.is_empty() {
        kind.to_ascii_uppercase()
    } else if html {
        "HTML".into()
    } else {
        "REPORT".into()
    };
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_aux_tab("canvas".into());
    bridge.set_mode(if native { "native_ui" } else { "report" }.into());
    bridge.set_tab("preview".into());
    bridge.set_kind(if native { "NATIVE".into() } else { badge.into() });
    // i18n: Artifact viewer, default title for a report without its own heading
    bridge.set_title(if title.is_empty() { clarp_core::tr!("Report").into() } else { title.into() });
    bridge.set_subtitle(summary.into());
    bridge.set_has_source(!raw_source.is_empty());
    bridge.set_source_text(raw_source.into());
    bridge.set_copy_text(raw_source.into());
    bridge.set_browser(browser);
    bridge.set_can_open_external(!native && (html || browser || !artifact_id.is_empty() || !raw_source.is_empty()));
    bridge.set_read_only(native || is_read_only);
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    bridge.set_network_access_info(network_access_info.into());
    bridge.set_links(links);
    bridge.set_can_save_artifact(is_message);
    bridge.set_saved_artifact(false);
    if bridge.get_blocks() != blocks {
        bridge.set_blocks(blocks);
    }
    let canvas_key = if !artifact_id.is_empty() {
        // The revision book outlives its panel. Reopening the same ID
        // through a different Host or credential must start another book.
        let session = artifact.as_ref().and_then(|a| a["session"].as_str()).unwrap_or_default();
        let scope = app.engine.borrow().artifact_host_scope(session).unwrap_or_default();
        format!("art:{}:{scope}:{artifact_id}", scope.len())
    } else if is_message {
        CURRENT_MESSAGE.with(|m| {
            m.borrow()
                .as_ref()
                .map(|c| format!("msg:{}", c.message_id))
                .unwrap_or_else(|| format!("report:{title}"))
        })
    } else {
        format!("report:{title}")
    };
    init_canvas_content(&bridge, &canvas_key, raw_source);
    clear_pdf_bridge(&bridge);
    sync_chat_artifacts(app, window);
    sync_aux_tabs(app, window);
    mark_panel_open(app, window);
    window.invoke_focus_artifact_panel();
    sync_webview(app, window);
    if html {
        schedule_bounds_settle();
    }
}

/// Displays a code block or table in the right-hand slide-in side panel.
pub fn show_block(
    app: &App,
    window: &AppWindow,
    block: MessageBlock,
    head: TableRow,
    body: ModelRc<TableRow>,
) {
    crate::updates_view::clear_current_report();
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    let is_code = block.kind == "code";
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_aux_tab("canvas".into());
    bridge.set_wrap(true);
    bridge.set_browser(false);
    bridge.set_read_only(false);
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    bridge.set_network_access_info(SharedString::new());
    bridge.set_links(0);
    bridge.set_can_save_artifact(false);
    bridge.set_saved_artifact(false);
    clear_pdf_bridge(&bridge);
    if is_code {
        let lang = block.language.as_str();
        let badge = if lang.is_empty() { "CODE".to_owned() } else { lang.to_ascii_uppercase() };
        // i18n: Artifact viewer, fallback title for a code sample without a language name
        let title = if lang.is_empty() { clarp_core::tr!("Code") } else { lang.to_owned() };
        let text = block.text.clone();
        bridge.set_mode("code".into());
        bridge.set_tab("source".into());
        bridge.set_kind(badge.into());
        bridge.set_title(title.clone().into());
        bridge.set_subtitle(SharedString::new());
        bridge.set_has_source(false);
        bridge.set_source_text(text.clone());
        bridge.set_copy_text(text.clone());
        bridge.set_can_open_external(!text.is_empty());
        bridge.set_code_block(block);
        let key = format!("code:{title}:{}", text.len());
        init_canvas_content(&bridge, &key, text.as_str());
    } else {
        let source = block.source.clone();
        bridge.set_mode("table".into());
        bridge.set_tab("preview".into());
        bridge.set_kind("TABLE".into());
        // i18n: artifact side panel title for an expanded Markdown table
        bridge.set_title(clarp_core::tr!("Table").into());
        bridge.set_subtitle(SharedString::new());
        bridge.set_has_source(!source.is_empty());
        bridge.set_source_text(source.clone());
        bridge.set_copy_text(source.clone());
        bridge.set_can_open_external(!source.is_empty());
        bridge.set_code_block(block);
        bridge.set_table_head(head);
        bridge.set_table_body(body);
        let key = format!("table:{}", source.len());
        init_canvas_content(&bridge, &key, source.as_str());
    }
    sync_chat_artifacts(app, window);
    sync_aux_tabs(app, window);
    mark_panel_open(app, window);
    window.invoke_focus_artifact_panel();
    sync_webview(app, window);
}

/// Opens a message (or its primary artifact) in the right-hand slide-in side panel.
pub fn open_message(app: &App, window: &AppWindow, pane_id: &str, message_id: &str) {
    let session = app.session_of(pane_id);
    if session.is_empty() {
        return;
    }
    // If the message has an attached viewable artifact, open that directly.
    let session_artifacts = app.engine.borrow().artifacts_for_session(&session);
    if let Some(art) = session_artifacts.iter().find(|a| {
        a.get("message_id").and_then(Value::as_str) == Some(message_id)
            && (is_pdf_artifact(a)
                || a.as_object().is_some_and(clarp_core::text::artifact_is_viewable_report)
                || matches!(a.get("type").and_then(Value::as_str), Some("native_ui" | "plan" | "code_change" | "data" | "release" | "html_form")))
    }) && let Some(id) = art.get("artifact_id").and_then(Value::as_str)
    {
        open_artifact_row(app, window, id, art.clone());
        return;
    }
    let Some(raw) = crate::select_text::message_text(app, pane_id, message_id) else {
        return;
    };
    let title = app.engine.borrow().chat_name(&session);
    let blocks: Vec<MessageBlock> = crate::view::coalesce_plain_prose(
        clarp_engine::blocks::blocks(&raw)
            .iter()
            .map(|b| crate::view::message_block(b, false))
            .collect(),
    );
    CURRENT_MESSAGE.with(|m| {
        *m.borrow_mut() = Some(MessageContext {
            session: session.clone(),
            message_id: message_id.to_owned(),
            markdown: raw.clone(),
        });
    });
    show_report(
        app,
        window,
        "",
        &title,
        "",
        "MESSAGE",
        false,
        false,
        0,
        ModelRc::new(VecModel::from(blocks)),
        &raw,
    );
    window.invoke_focus_report();
}

fn reset_closed_panel(window: &AppWindow) {
    if let Some(app) = crate::app() {
        app.engine.borrow_mut().close_native_canvas();
    }
    crate::native_ui::clear(window);
    crate::updates_view::clear_current_report();
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_open() {
        bridge.set_open(false);
    }
    if bridge.get_fullscreen() {
        bridge.set_fullscreen(false);
    }
    if bridge.get_can_save_artifact() {
        bridge.set_can_save_artifact(false);
    }
    if bridge.get_saved_artifact() {
        bridge.set_saved_artifact(false);
    }
    if bridge.get_can_open_external() {
        bridge.set_can_open_external(false);
    }
    bridge.set_read_only(false);
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    if !bridge.get_network_access_info().is_empty() {
        bridge.set_network_access_info(SharedString::new());
    }
    if bridge.get_webview_active() {
        bridge.set_webview_active(false);
    }
    if !bridge.get_webview_hint().is_empty() {
        bridge.set_webview_hint(SharedString::new());
    }
    if !bridge.get_source_text().is_empty() {
        bridge.set_source_text(SharedString::new());
    }
    if !bridge.get_copy_text().is_empty() {
        bridge.set_copy_text(SharedString::new());
    }
    bridge.set_editing(false);
    bridge.set_editable(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(SharedString::new());
    bridge.set_steer_instruction(SharedString::new());
    bridge.set_cursor_offset(0);
    clear_canvas_versions(&bridge);
    clear_pdf_bridge(&bridge);
    crate::model_sync::clear_model_rc(&bridge.get_blocks(), |m| bridge.set_blocks(m));
    crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
    crate::model_sync::clear_model_rc(&bridge.get_table_body(), |m| bridge.set_table_body(m));
    crate::model_sync::clear_model_rc(&bridge.get_items(), |m| bridge.set_items(m));
    crate::model_sync::clear_model_rc(&bridge.get_file_diffs(), |m| bridge.set_file_diffs(m));
    crate::model_sync::clear_model_rc(&bridge.get_aux_jobs(), |m| bridge.set_aux_jobs(m));
    crate::model_sync::clear_model_rc(&bridge.get_aux_helpers(), |m| bridge.set_aux_helpers(m));
    crate::model_sync::clear_model_rc(&bridge.get_terminal_entries(), |m| bridge.set_terminal_entries(m));
    crate::model_sync::clear_model_rc(&bridge.get_source_items(), |m| bridge.set_source_items(m));
    let report = window.global::<crate::ReportBridge>();
    crate::model_sync::clear_model_rc(&report.get_blocks(), |m| report.set_blocks(m));
    crate::model_sync::clear_model_rc(&report.get_block_view_body(), |m| report.set_block_view_body(m));
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    CURRENT_CANVAS_KEY.with(|k| k.borrow_mut().clear());
    CURRENT_CLEAN_TEXT.with(|t| t.borrow_mut().clear());
    CURRENT_DRAFT_TEXT.with(|t| t.borrow_mut().clear());
    PINNED_SOURCES.with(|s| *s.borrow_mut() = None);
    LIST_FINGERPRINT.with(|fp| fp.borrow_mut().clear());
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_focused(false);
    bridge.set_report_offset(0.0);
    PANEL_BOUNDS.with(|b| b.set(PreviewBounds::default()));
    panel_webview::teardown();
}

/// Closes the side panel (and its workspace Artifact pane) and clears `"report"` / `"block"` overlay if active.
pub fn close(app: &App, window: &AppWindow) {
    reset_closed_panel(window);
    let closed_pane = app.engine.borrow_mut().with_panes(|p| p.close_artifact_panes());
    if closed_pane {
        let changes = app.engine.borrow_mut().pump();
        if !changes.is_empty() {
            app.refresh_panes(window, &changes);
        }
    }
    let overlay = app.overlay.borrow().clone();
    if overlay == "report" || overlay == crate::block_view::OVERLAY {
        crate::commands::close_overlay(app, window);
    } else if closed_pane && window.get_surface() == "chats" {
        app.focus_composer();
    }
}

/// Called from `commands::close_overlay` when `"report"` or `"block"` closes.
pub fn on_overlay_closed(window: &AppWindow, closed: &str) {
    if closed == "report" || closed == crate::block_view::OVERLAY {
        reset_closed_panel(window);
        if let Some(app) = crate::app() {
            let closed_pane = app.engine.borrow_mut().with_panes(|p| p.close_artifact_panes());
            if closed_pane {
                let changes = app.engine.borrow_mut().pump();
                if !changes.is_empty() {
                    app.refresh_panes(window, &changes);
                }
            }
        }
    }
}

// =============================================================================
// Living Canvas: Inline Editing, Revision History, Unified Diff, Steering, Export
// =============================================================================

