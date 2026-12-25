//! Right-hand slide-in Artifacts side panel (`artifact_panel.slint`).
//!
//! Opens reports, documents, plans, research, HTML forms/reports, inline PDFs,
//! images, native canvases, code blocks, tables, long messages, and the
//! publishing chat's artifacts alongside the live workspace.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model, SharedString};

use crate::panel_webview::{self, MountOutcome, PreviewBounds};
use crate::{
    App, AppWindow, ArtifactPanelBridge, LinkHints, MessageBlock, PanelArtifactItem,
    PlaybackBridge, TableRow, control::bindings::*,
};

const MAX_INLINE_PDF_PAGES: usize = 40;
const PDF_PAGE_MAX_SIDE: u32 = 2048;

mod canvas;
mod citations;
mod external;
mod pdf;
#[cfg(feature = "embedded-webview")]
mod media;
#[cfg(all(feature = "embedded-webview", feature = "e2e"))]
pub(crate) use media::test_page as test_media_page;
mod reader;
mod viewer;
mod zoom;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod history_tests;

#[allow(unused_imports)]
pub use clarp_presenter::artifact_panel::{
    Citation, DiffLine, PanelRoute, artifact_summary, compute_unified_diff,
    excerpt_around_offset, extract_citations, format_file_size, format_steer_prompt,
    is_image_file_artifact, is_pdf_artifact, kind_badge, list_fingerprint, normalize_zoom,
    panel_route_for_artifact, parse_file_url, read_cited_file, session_artifacts, zoom_label,
};
#[allow(unused_imports)]
pub use citations::{
    message_sources_chips, message_sources_count, open_message_sources, open_source_target,
    sync_aux_tabs, update_pane_citations,
};
#[allow(unused_imports)]
pub use external::open_external;
pub use pdf::settle_inline_fetches;
#[allow(unused_imports)]
pub use zoom::{
    pointer_in_panel, set_zoom, should_handle_zoom, step_zoom, zoom_in, zoom_out, zoom_reset,
};

use canvas::{
    clear_canvas_versions, on_canvas_edit_changed, revert_canvas_edit,
    run_export_action, save_canvas_edit, select_canvas_version, steer_canvas,
    step_canvas_version, toggle_canvas_edit,
};

#[derive(Clone, Default)]
pub(super) struct MessageContext {
    pub(super) session: String,
    pub(super) message_id: String,
    pub(super) markdown: String,
}

#[derive(Clone)]
struct RenderedPdfPage {
    number: i32,
    pixels: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    width: f32,
    height: f32,
}

struct RenderedPdf {
    pages: Vec<RenderedPdfPage>,
    total_pages: i32,
    truncated: bool,
}

thread_local! {
    /// The artifact_id currently displayed in the panel ("" when showing a
    /// code/table block, a message, or the chat artifacts list).
    static CURRENT_ID: RefCell<String> = const { RefCell::new(String::new()) };
    /// Whether the currently displayed panel item is an HTML / SVG artifact
    /// eligible for the lazy embedded WebView.
    static CURRENT_IS_HTML: Cell<bool> = const { Cell::new(false) };
    /// Context for the chat message currently inspected in the panel (so the
    /// header "Save as artifact" button can save it).
    static CURRENT_MESSAGE: RefCell<Option<MessageContext>> = const { RefCell::new(None) };
    /// Last reported logical preview body bounds from `ArtifactSidePanel`.
    static PREVIEW_BOUNDS: Cell<PreviewBounds> = const { Cell::new(PreviewBounds { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }) };
    /// Last reported logical outer bounds of `ArtifactSidePanel` (for accurate
    /// Ctrl+wheel zoom routing wherever the artifact pane is moved).
    static PANEL_BOUNDS: Cell<PreviewBounds> = const { Cell::new(PreviewBounds { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }) };
    /// One-shot timer to re-sync bounds after the 180 ms slide animation settles.
    static SETTLE_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// Auto-dismiss timer for the "Saved as artifact" toast.
    static TOAST_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// Ordered artifact_ids currently listed in the panel's switcher.
    static LIST_IDS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Session whose artifacts list is currently loaded in the panel.
    static LIST_SESSION: RefCell<String> = const { RefCell::new(String::new()) };
    static LIST_PAIRING: RefCell<Option<clarp_engine::MediaPairing>> = const { RefCell::new(None) };
    /// Fingerprint of the last synced chat-artifacts list so streaming
    /// `Change::Conversation` ticks skip rebuilding `PanelArtifactItem`s and
    /// re-parsing RFC3339 timestamps when nothing in the list changed.
    static LIST_FINGERPRINT: RefCell<String> = const { RefCell::new(String::new()) };
    /// A bridge update holds a snapshot without cloning document bodies or
    /// keeping a RefCell borrow across potentially reentrant model updates.
    static CANVAS_REVISIONS: RefCell<canvas::History> = RefCell::new(canvas::History::default());
    /// The bridge owns the current source and draft, including oversized documents.
    static CURRENT_CANVAS_KEY: RefCell<Option<canvas::CanvasKey>> = const { RefCell::new(None) };
    /// Extracted citations per `(pane_id, message_id)` for inline chips and the Sources drawer.
    static MESSAGE_CITATIONS: RefCell<HashMap<(String, String), Vec<Citation>>> = RefCell::new(HashMap::new());
    /// When the user clicks a reply's `Sources (N)` pill, pins that message's
    /// sources in the drawer until the session changes or another source set opens.
    static PINNED_SOURCES: RefCell<Option<(String, Vec<Citation>)>> = const { RefCell::new(None) };
}

pub fn is_open(window: &AppWindow) -> bool {
    window.global::<ArtifactPanelBridge>().get_open()
}

/// Keep only the current inline preview when the window is hidden or occluded.
pub(crate) fn trim_caches(window: &AppWindow) {
    panel_webview::release_blank();
    pdf::trim_caches(is_open(window));
}

pub fn is_fullscreen(window: &AppWindow) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.get_open() && bridge.get_fullscreen()
}

pub fn bind(window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    reader::install(&bridge);
    bridge.bind_close(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            close(&app, &window);
        }
    });
    bridge.bind_audio_chapter(|index| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && audio_panel_active(&window)
            && crate::playback::audio::chapter(&app, &window, &serde_json::json!({"index":index})).is_err()
        {
            crate::artifacts_view::unavailable(&app);
        }
    });
    bridge.bind_toggle_panel(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            toggle(&app, &window);
        }
    });
    bridge.bind_open_chat_artifacts(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_list(&app, &window, &session);
        }
    });
    bridge.bind_select_item(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_list_item(&app, &window, &id);
        }
    });
    bridge.bind_step_item(|delta| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            step_item(&app, &window, delta);
        }
    });
    bridge.bind_show_list(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let session = LIST_SESSION.with_borrow(Clone::clone);
            show_list(&app, &window, &session);
        }
    });
    bridge.bind_open_browser(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_panel_browser(&app, &window);
        }
    });
    bridge.bind_open_external(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            external::open_external(&app, &window);
        }
    });
    bridge.bind_open_link(|index| {
        crate::updates_view::open_report_link(index);
    });
    bridge.bind_link_clicked(|url| {
        crate::open_link(&url);
    });
    bridge.bind_image_moved(|delta| {
        if let Some(window) = crate::window() {
            let bridge = window.global::<ArtifactPanelBridge>();
            let count = bridge.get_images().row_count() as i32;
            if count > 0 {
                let next = (bridge.get_image_index() + delta).rem_euclid(count);
                bridge.set_image_index(next);
            }
        }
    });
    bridge.bind_tab_changed(|_| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::artifacts_view::cancel_pending_open(&app);
            sync_webview(&app, &window);
        }
    });
    bridge.bind_fullscreen_changed(|_| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            window.invoke_focus_artifact_panel();
            sync_webview(&app, &window);
            schedule_bounds_settle();
        }
    });
    bridge.bind_bounds_changed(|x, y, width, height| {
        let bounds = PreviewBounds {
            x: f64::from(x),
            y: f64::from(y),
            width: f64::from(width),
            height: f64::from(height),
        };
        PREVIEW_BOUNDS.with(|b| b.set(bounds));
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if panel_webview::is_alive() {
                panel_webview::set_bounds(&window, bounds);
            } else {
                sync_webview(&app, &window);
            }
        }
    });
    bridge.bind_panel_bounds_changed(|x, y, width, height| {
        PANEL_BOUNDS.with(|b| {
            b.set(PreviewBounds {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(width),
                height: f64::from(height),
            });
        });
    });
    bridge.bind_sync_webview(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            sync_webview(&app, &window);
        }
    });
    bridge.bind_save_as_artifact(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            save_current_message_as_artifact(&app, &window);
        }
    });
    bridge.bind_zoom_in(|| {
        if let Some(window) = crate::window() {
            zoom_in(&window);
        }
    });
    bridge.bind_zoom_out(|| {
        if let Some(window) = crate::window() {
            zoom_out(&window);
        }
    });
    bridge.bind_zoom_reset(|| {
        if let Some(window) = crate::window() {
            zoom_reset(&window);
        }
    });
    bridge.bind_aux_tab_changed(|tab| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::artifacts_view::cancel_pending_open(&app);
            if tab != "canvas" && window.global::<ArtifactPanelBridge>().get_mode() == "native_ui" {
                window.global::<crate::NativeBridge>().set_keyboard(false);
            }
            if tab == "jobs" {
                app.engine.borrow_mut().load_background_jobs();
            }
            sync_aux_tabs(&app, &window);
            sync_webview(&app, &window);
        }
    });
    bridge.bind_toggle_edit(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            toggle_canvas_edit(&app, &window);
        }
    });
    bridge.bind_edit_changed(|text| {
        if let Some(window) = crate::window() {
            on_canvas_edit_changed(&window, text.as_str());
        }
    });
    bridge.bind_save_edit(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            save_canvas_edit(&app, &window);
        }
    });
    bridge.bind_revert_edit(|| {
        if let Some(window) = crate::window() {
            revert_canvas_edit(&window);
        }
    });
    bridge.bind_select_version(|idx| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            select_canvas_version(&app, &window, idx);
        }
    });
    bridge.bind_step_version(|delta| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            step_canvas_version(&app, &window, delta);
        }
    });
    bridge.bind_steer_canvas(|instruction, send_now| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            steer_canvas(&app, &window, instruction.as_str(), send_now);
        }
    });
    bridge.bind_export_action(|action| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            run_export_action(&app, &window, action.as_str());
        }
    });
    bridge.bind_open_file_diff(|artifact_id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let session = app.active_session();
            viewer::open_item(&app, &window, &artifact_id, &session, Some("code_change"));
        }
    });
    bridge.bind_open_aux_job(|job_id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_job(&app, &window, job_id.as_str(), false);
        }
    });
    bridge.bind_open_aux_helper(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_helper(&app, &window, session.as_str());
        }
    });
    bridge.bind_stop_aux_work(|kind, id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::stop_direct(&app, kind.as_str(), id.as_str());
            crate::pump_now(&app);
            sync_aux_tabs(&app, &window);
        }
    });
    bridge.bind_open_interactive_terminal(|| {
        if let Some(app) = crate::app() {
            let session = app.active_session();
            if !session.is_empty() {
                app.engine.borrow_mut().open_agent_terminal(&session);
            }
        }
    });
    bridge.bind_move_library(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && let Some((id, session)) = library_target(&app, &window)
        {
            crate::artifacts_library_view::choose_move(&app, &window, &id, &session, true);
        }
    });
    bridge.bind_open_source(|kind, target| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_source_target(&app, &window, kind.as_str(), target.as_str());
        }
    });
}

pub(super) fn schedule_bounds_settle() {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, Duration::from_millis(210), || {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            sync_webview(&app, &window);
        }
    });
    SETTLE_TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

pub(super) fn clear_pdf_bridge(bridge: &ArtifactPanelBridge<'_>) {
    pdf::retire();
    crate::model_sync::clear_model_rc(&bridge.get_pdf_pages(), |m| bridge.set_pdf_pages(m));
    if bridge.get_pdf_page_count() != 0 {
        bridge.set_pdf_page_count(0);
    }
    if !bridge.get_pdf_status().is_empty() {
        bridge.set_pdf_status(SharedString::new());
    }
    if !bridge.get_pdf_error().is_empty() {
        bridge.set_pdf_error(SharedString::new());
    }
    if bridge.get_pdf_truncated() {
        bridge.set_pdf_truncated(false);
    }
}

pub(crate) fn audio_panel_active(window: &AppWindow) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.get_open() && bridge.get_mode() == "audio"
}

// The embedded media page owns a separate decoder. Mount the native player
// here so local controls and remote commands share one playhead.
pub(crate) fn open_audio_player(app: &App, window: &AppWindow, id: &str) -> Result<(), String> {
    let row = app.engine.borrow().artifact_row(id).ok_or("audio unavailable")?.into_owned();
    let chapters: Vec<SharedString> = row["chapters"].as_array().into_iter().flatten()
        .map(|chapter| chapter["title"].as_str().unwrap_or_default().into())
        .collect();
    crate::artifacts_view::cancel_pending_open(app);
    pdf::show_inline_summary(app, window, &row);
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_audio_chapters(slint::ModelRc::new(slint::VecModel::from(chapters)));
    bridge.set_mode("audio".into());
    bridge.set_fullscreen(true);
    bridge.invoke_fullscreen_changed(true);
    crate::playback::audio::show_panel();
    Ok(())
}

pub(crate) fn open_artifact(app: &App, window: &AppWindow, id: &str) {
    let session = app.engine.borrow().artifact_row(id)
        .map(|row| row["session"].as_str().unwrap_or_default().to_owned())
        .unwrap_or_else(|| app.active_session());
    viewer::open_item(app, window, id, &session, None);
}

pub(crate) fn open_artifact_row(app: &App, window: &AppWindow, id: &str, row: serde_json::Value) {
    if row["artifact_id"] != id {
        crate::artifacts_view::unavailable(app);
        return;
    }
    let session = row["session"].as_str().unwrap_or_default();
    viewer::open_item(app, window, id, session, row["type"].as_str());
}

/// Replace the report and its child page before opening the overlay. The
/// overlay itself synchronizes the webview and must not remount an old form.
pub(crate) fn open_native(app: &App, window: &AppWindow, id: &str, session: &str) {
    let selected = {
        let engine = app.engine.borrow();
        // A sessionless row cannot select a Host on a merged connection.
        if matches!(id, "" | "." | "..") || (session.is_empty() && !engine.peer_hosts().is_empty()) {
            None
        } else {
            crate::artifacts_view::scoped_row(&engine, id, session)
                .filter(|row| row["type"] == "native_ui")
                .zip(engine.artifact_host_scope(session))
                .map(|(row, scope)| (row.into_owned(), scope))
        }
    };
    let Some((row, scope)) = selected else {
        crate::artifacts_view::unavailable(app);
        return;
    };
    let opened = {
        let mut engine = app.engine.borrow_mut();
        engine.open_native_canvas(&row);
        engine.native_canvas().is_some_and(|canvas| {
            canvas.id == id && canvas.session == session && canvas.scope == scope
        })
    };
    if !opened {
        app.engine.borrow_mut().close_native_canvas();
        crate::native_ui::show(app, window);
        crate::artifacts_view::unavailable(app);
        return;
    }
    crate::updates_view::clear_current_report();
    panel_webview::teardown();
    crate::native_ui::clear(window);
    crate::commands::open_overlay(app, window, "report");
    let title = row["title"].as_str().unwrap_or_default();
    show_sourced_report(
        app, window, ReportSource::Native(id), title, "", &clarp_presenter::artifacts::card_label("native_ui"),
        false, false, 0, slint::ModelRc::default(), "",
    );
    crate::native_ui::show(app, window);
}

/// Another device may have gone on in the audio shown here.
#[cfg(feature = "embedded-webview")]
pub(crate) fn follow_audio(app: &App) {
    media::follow(app);
}

pub(crate) fn refresh_attachment(app: &App, window: &AppWindow) {
    #[cfg(feature = "embedded-webview")]
    if media::active() {
        sync_webview(app, window);
    }
    refresh_form(app, window);
}

/// Project the existing native form into Canvas, using the same draft and
/// submit state as its chat card.
pub(crate) fn refresh_form(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() || bridge.get_mode() != "form" {
        return;
    }
    let id = CURRENT_ID.with_borrow(Clone::clone);
    if !viewer::artifact_current(app, &id) {
        bridge.set_form_item(crate::ArtifactItem::default());
        return;
    }
    let engine = app.engine.borrow();
    let mut item = crate::ArtifactItem { id: id.as_str().into(), ..Default::default() };
    let row = crate::artifacts_view::panel_row(&engine, &id);
    let label = row.as_ref().and_then(|row| row["answered_label"].as_str());
    crate::form_view::spec_fields(&mut item, engine.render_spec(&id), label);
    if bridge.get_form_item() != item {
        bridge.set_form_item(item);
    }
}

pub(crate) fn library_target(app: &App, window: &AppWindow) -> Option<(String, String)> {
    if !is_open(window) {
        return None;
    }
    let id = CURRENT_ID.with_borrow(Clone::clone);
    if id.is_empty() || !viewer::artifact_current(app, &id) {
        return None;
    }
    let engine = app.engine.borrow();
    let row = crate::artifacts_view::panel_row(&engine, &id)?;
    let session = row["session"].as_str()?;
    (engine.can_move_artifact_to_library(session) && engine.library_action_row(session, &id).is_some())
        .then(|| (id, session.to_owned()))
}

pub(crate) fn form_action_current(app: &App, window: &AppWindow, id: &str) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.get_mode() != "form"
        || !CURRENT_ID.with_borrow(|current| current == id)
        || viewer::artifact_current(app, id)
}

/// Reconciles the lazy embedded `wry` WebView with the side panel's state,
/// active tab, `inpanelwebview` setting, and covering
/// Slint overlays.
pub fn sync_webview(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let open = bridge.get_open();
    bridge.set_can_move_library(library_target(app, window).is_some());
    let is_report_mode = bridge.get_mode() == "report";
    let on_preview_tab =
        bridge.get_aux_tab() == "canvas" && bridge.get_tab() == "preview" && !bridge.get_editing();
    reader::sync(&bridge);
    let is_html = CURRENT_IS_HTML.with(|h| h.get());
    let artifact_id = CURRENT_ID.with(|c| c.borrow().clone());
    let enabled = clarp_core::prefs::in_panel_webview_enabled(app.engine.borrow().settings());
    if !enabled {
        panel_webview::release_blank();
    }

    let overlay = app.overlay.borrow().clone();
    let covered = panel_webview::is_covered(
        &overlay,
        window.get_switcher_open(),
        window.get_surface().as_str(),
        window.global::<PlaybackBridge>().get_fullscreen(),
        window.global::<LinkHints>().get_active(),
    ) || window.window().is_minimized();
    let visible = on_preview_tab && !covered && !bridge.get_reader_active();
    let bounds = PREVIEW_BOUNDS.with(|b| b.get());

    #[cfg(feature = "embedded-webview")]
    if let Some(outcome) = media::sync(app, window, open && is_report_mode && visible, bounds) {
        apply_webview_outcome(&bridge, outcome);
        return;
    }

    let should_exist = open && is_report_mode && is_html && enabled
        && report_is_current(app, window, &artifact_id);
    if !should_exist {
        panel_webview::teardown();
        apply_webview_outcome(&bridge, MountOutcome::TornDown);
        return;
    }

    // A software display (including a headless viewer) cannot embed a
    // native child. Avoid opening a journal just to present a fallback.
    if on_preview_tab && !covered && !panel_webview::is_alive() && !panel_webview::is_supported(window) {
        bridge.set_webview_active(false);
        let hint = panel_webview::unavailable_hint();
        if bridge.get_webview_hint() != hint {
            bridge.set_webview_hint(hint.into());
        }
        return;
    }

    let url = if visible || panel_webview::is_alive() {
        crate::artifacts_view::serve_html_url(app, &artifact_id).unwrap_or_default()
    } else {
        String::new()
    };
    let zoom = f64::from(normalize_zoom(bridge.get_zoom()));
    let outcome = panel_webview::sync(window, should_exist && (!url.is_empty() || !visible), visible, &url, bounds, zoom);
    apply_webview_outcome(&bridge, outcome);
}

fn apply_webview_outcome(bridge: &ArtifactPanelBridge<'_>, outcome: MountOutcome) {
    let (next_active, next_hint) = match outcome {
        MountOutcome::Active => (true, String::new()),
        MountOutcome::Hidden | MountOutcome::TornDown => (false, String::new()),
        MountOutcome::Fallback(hint) => (false, hint),
    };
    if next_active { reader::reset(bridge); }
    if bridge.get_webview_active() != next_active {
        bridge.set_webview_active(next_active);
    }
    if bridge.get_webview_hint() != next_hint {
        bridge.set_webview_hint(next_hint.into());
    }
}

/// Shows a transient confirmation toast (e.g. "Saved as artifact").
pub fn show_save_toast(window: &AppWindow, text: &str) {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_save_toast(text.into());
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, Duration::from_millis(2200), || {
        if let Some(window) = crate::window() {
            window.global::<ArtifactPanelBridge>().set_save_toast(SharedString::new());
        }
    });
    TOAST_TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

/// Saves an assistant message from a chat pane as a persistent `document`
/// artifact via `POST /artifacts`.
pub fn save_message_as_artifact(app: &Rc<App>, window: &AppWindow, pane_id: &str, message_id: &str) {
    let session = app.session_of(pane_id);
    if viewer::chat_key(&app.engine.borrow(), &session, message_id).is_none() {
        recipient_unavailable(window);
        return;
    }
    let Some(markdown) = crate::select_text::message_text(app, pane_id, message_id) else {
        return;
    };
    if app.engine.borrow_mut().save_answer_as_artifact(&session, message_id, &markdown) {
        // i18n: toast shown after saving an assistant answer as an artifact
        show_save_toast(window, &clarp_core::tr!("Saved as artifact"));
        crate::pump_now(app);
    }
}

fn recipient_unavailable(window: &AppWindow) {
    // i18n: the original chat or computer pairing is no longer available
    show_save_toast(window, &clarp_core::tr!("Chat unavailable. Reopen the original item."));
}

fn save_current_message_as_artifact(app: &Rc<App>, window: &AppWindow) {
    let ctx = CURRENT_MESSAGE.with(|m| m.borrow().clone());
    let Some(ctx) = ctx else { return };
    let current = CURRENT_CANVAS_KEY.with(|k| {
        k.borrow().as_ref().is_some_and(|key| viewer::message_current(&app.engine.borrow(), key, &ctx))
    });
    if !current {
        recipient_unavailable(window);
        return;
    }
    if app.engine.borrow_mut().save_answer_as_artifact(&ctx.session, &ctx.message_id, &ctx.markdown) {
        let bridge = window.global::<ArtifactPanelBridge>();
        bridge.set_saved_artifact(true);
        // i18n: toast shown after saving an assistant answer as an artifact
        show_save_toast(window, &clarp_core::tr!("Saved as artifact"));
        crate::pump_now(app);
    }
}

/// Only the open chat switcher needs a per-session list and count.
pub fn sync_chat_artifacts_if_open(app: &App, window: &AppWindow) {
    crate::artifacts_view::cancel_hidden_open(app, window);
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_open() {
        sync_chat_artifacts(app, window);
        sync_aux_tabs(app, window);
        return;
    }
    LIST_FINGERPRINT.with(|fp| fp.borrow_mut().clear());
    if bridge.get_total_count() != 0 {
        bridge.set_total_count(0);
    }
    crate::model_sync::clear_model_rc(&bridge.get_items(), |m| bridge.set_items(m));
}

/// Keep the switcher on the publishing chat when a list opens a canvas
/// without changing the active chat.
pub fn sync_chat_artifacts(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let current = CURRENT_ID.with_borrow(Clone::clone);
    let session = match bridge.get_mode().as_str() {
        "native_ui" => app.engine.borrow().native_canvas().map(|c| c.session.clone()).unwrap_or_default(),
        "list" if bridge.get_open() || bridge.get_aux_tab() == "canvas" => LIST_SESSION.with_borrow(Clone::clone),
        "report" | "pdf" | "image" if !current.is_empty() => {
            crate::updates_view::current_report_session(&current).or_else(|| {
                let engine = app.engine.borrow();
                let row = engine.artifact_row(&current)?;
                row["session"].as_str().map(str::to_owned)
            }).unwrap_or_default()
        }
        "report" => CURRENT_MESSAGE.with_borrow(|m| m.as_ref().map(|ctx| ctx.session.clone()))
            .unwrap_or_else(|| app.active_session()),
        _ => app.active_session(),
    };
    let cached_len = LIST_IDS.with(|l| l.borrow().len());
    let (fp, pairing, projected) = {
        let engine = app.engine.borrow();
        let pairing = engine.media_pairing_for(&session);
        // Filter the merged list once, even on a miss in a sparse session. Questions and decisions stay in Updates.
        let artifacts: Vec<_> = session_artifacts(engine.update_artifacts(), &session).filter(|a| !clarp_core::artifact_summary::asks_the_user(a["type"].as_str().unwrap_or_default())).collect();
        let fp = list_fingerprint(&session, &current, artifacts.iter().copied());
        if LIST_FINGERPRINT.with(|last| *last.borrow() == fp)
            && LIST_PAIRING.with_borrow(|listed| *listed == pairing)
            && bridge.get_items().row_count() == cached_len
        {
            return;
        }
        (fp, pairing, clarp_presenter::artifact_panel::project_panel_artifacts(artifacts, &current))
    };
    let items: Vec<PanelArtifactItem> = projected
        .items
        .into_iter()
        .map(|item| PanelArtifactItem {
            id: item.id.into(),
            kind: item.kind.into(),
            title: item.title.into(),
            summary: item.summary.into(),
            stamp: item.stamp.into(),
            active: item.active,
        })
        .collect();
    let total = items.len() as i32;
    let current_index = projected.current_index;
    LIST_IDS.with(|l| *l.borrow_mut() = projected.ids);
    LIST_SESSION.with(|s| *s.borrow_mut() = session);
    LIST_PAIRING.with_borrow_mut(|p| *p = pairing);
    LIST_FINGERPRINT.with(|last| *last.borrow_mut() = fp);
    crate::model_sync::sync_model_rc(&bridge.get_items(), items, |m| bridge.set_items(m));
    if bridge.get_total_count() != total {
        bridge.set_total_count(total);
    }
    if bridge.get_current_index() != current_index {
        bridge.set_current_index(current_index);
    }
    let clamped = if total <= 0 {
        -1
    } else if current_index >= 0 {
        current_index
    } else {
        bridge.get_selected_index().clamp(0, total - 1)
    };
    if bridge.get_selected_index() != clamped {
        bridge.set_selected_index(clamped);
    }
}

/// Handles keyboard navigation while the right-hand Artifacts panel has focus
/// (or is fullscreen). Returns `false` for scroll/link/global keys so the
/// panel's `FocusScope` or global shortcuts handle them normally.
pub fn key(app: &Rc<App>, window: &AppWindow, chord: &str) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() {
        return false;
    }
    if chord == "Escape" && bridge.get_reader_active() {
        reader::hide(&bridge);
        return true;
    }
    if bridge.get_editing() {
        if chord == "Escape" {
            bridge.set_editing(false);
            sync_webview(app, window);
            return true;
        }
        return false;
    }
    if bridge.get_aux_tab() != "canvas" {
        if chord == "Escape" {
            close(app, window);
            return true;
        }
        return false;
    }
    let action = crate::keymap::local_action("artifact-viewer", chord);
    if action == Some("viewer-find") && reader::show(&bridge) {
        return true;
    }
    if action == Some("viewer-fullscreen") {
        let fullscreen = !bridge.get_fullscreen();
        bridge.set_fullscreen(fullscreen);
        bridge.invoke_fullscreen_changed(fullscreen);
        return true;
    }
    if action == Some("viewer-wrap") && bridge.get_showing_source() {
        bridge.set_wrap(!bridge.get_wrap());
        return true;
    }
    if action == Some("viewer-copy") && !bridge.get_export_text().is_empty()
        && matches!(bridge.get_mode().as_str(), "code" | "table" | "report")
    {
        window.global::<crate::BlockBridge>().invoke_copy(bridge.get_export_text());
        return true;
    }
    let mode = bridge.get_mode();
    if mode == "native_ui" && crate::native_ui::canvas_key(window, chord) {
        return true;
    }
    let total = LIST_IDS.with(|l| l.borrow().len()) as i32;
    if mode == "list" {
        let cur = bridge.get_selected_index();
        match chord {
            "Up" | "K" if total > 0 => {
                bridge.set_selected_index((cur - 1).clamp(0, total - 1));
                return true;
            }
            "Down" | "J" if total > 0 => {
                let next = if cur < 0 { 0 } else { (cur + 1).clamp(0, total - 1) };
                bridge.set_selected_index(next);
                return true;
            }
            "Home" | "G" if total > 0 => {
                bridge.set_selected_index(0);
                return true;
            }
            "End" | "Shift+G" if total > 0 => {
                bridge.set_selected_index(total - 1);
                return true;
            }
            "Return" | "Right" | "Space" if total > 0 => {
                let idx = cur.clamp(0, total - 1) as usize;
                let id = LIST_IDS.with(|l| l.borrow().get(idx).cloned());
                if let Some(id) = id {
                    open_list_item(app, window, &id);
                    return true;
                }
            }
            "Escape" => {
                close(app, window);
                return true;
            }
            _ => {}
        }
        return false;
    }
    match action.unwrap_or(chord) {
        "viewer-previous" => {
            if mode == "image" && bridge.get_images().row_count() > 1 {
                bridge.invoke_image_moved(-1);
                return true;
            }
            if total > 1 {
                step_item(app, window, -1);
                return true;
            }
        }
        "viewer-next" => {
            if mode == "image" && bridge.get_images().row_count() > 1 {
                bridge.invoke_image_moved(1);
                return true;
            }
            if total > 1 {
                step_item(app, window, 1);
                return true;
            }
        }
        "viewer-list" if total > 0 => {
            let session = LIST_SESSION.with_borrow(Clone::clone);
            show_list(app, window, &session);
            return true;
        }
        "B" if bridge.get_browser() => {
            bridge.invoke_open_browser();
            return true;
        }
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if bridge.get_links() > 0 => {
            if let Ok(n) = chord.parse::<i32>() {
                bridge.invoke_open_link(n - 1);
                return true;
            }
        }
        "escape" => {
            close(app, window);
            return true;
        }
        _ => {}
    }
    false
}


pub(crate) use viewer::current_id;
pub use viewer::{close, on_overlay_closed, open_list, open_message, show_block, show_report, toggle};
pub(crate) use viewer::{
    can_refresh_report, report_is_current, report_owner_current,
    show_sourced_report, ReportSource,
};
pub(crate) use external::open_panel_browser;
use viewer::{find_artifact, mark_panel_open, open_list_item, show_list, step_item};
