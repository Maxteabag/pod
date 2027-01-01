use super::*;
use crate::people_view::shelf;
use clarp_core::chat_key::names_shared;

thread_local! {
    /// The chat in which something was read before the panel was closed.
    static READ_IN: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// The panel is closed, and lists nothing any more.
pub(super) fn leave_list() {
    let left = LIST_SESSION.take();
    if !left.is_empty() {
        READ_IN.set(left);
    }
}

/// Toggles the right-hand Artifacts panel from the NavRail button.
pub fn toggle(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_open() {
        close(app, window);
    } else {
        let session = app.active_name();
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

pub(in crate::artifact_panel) fn show_list(app: &App, window: &AppWindow, session: &str) {
    begin_direct_view(app);
    let before = LIST_SESSION.with_borrow_mut(|s| std::mem::replace(s, session.to_owned()));
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    let shared = shelf::look(app, session);
    let name = if session.is_empty() {
        String::new()
    } else if shared {
        shelf::owner(app, session).unwrap_or_default()
    } else {
        app.engine.borrow().chat_name(session)
    };
    let bridge = window.global::<ArtifactPanelBridge>();
    // The list of another chat begins at its top.
    let before = if before.is_empty() { READ_IN.take() } else { before };
    let prior_index = if before == session { bridge.get_current_index() } else { 0 };
    super::super::reader::reset(&bridge);
    bridge.set_aux_tab("canvas".into());
    bridge.set_mode("list".into());
    bridge.set_tab("preview".into());
    bridge.set_editing(false);
    bridge.set_editable(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(SharedString::new());
    clear_canvas();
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

/// Marks the artifact panel open, in its own pane, which is the active one from
/// now on.
pub(in crate::artifact_panel) fn mark_panel_open(app: &App, window: &AppWindow) {
    mark_panel_shown(app, window);
    take_its_pane(app, window);
}

/// The panel shows something else. Whoever works beside it stays there.
pub(in crate::artifact_panel) fn mark_panel_shown(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_mode() != "native_ui" && app.engine.borrow().native_canvas().is_some() {
        app.engine.borrow_mut().close_native_canvas();
        crate::native_ui::clear(window);
    }
    let file = matches!(bridge.get_mode().as_str(), "pdf" | "image");
    if !bridge.get_open() || !file {
        super::super::pdf::cancel_open();
    }
    bridge.set_can_save_file(false);
    if bridge.get_aux_tab() == "canvas" {
        if file {
            // A file can replace a still-hydrating report in the same overlay.
            app.engine.borrow_mut().set_artifact_in_view(None);
        }
        let engine = app.engine.borrow();
        let id = CURRENT_ID.with(|c| c.borrow().clone());
        if file || bridge.get_mode() == "native_ui" {
            // Files and native canvases have no text history. Capture the
            // Audio Overview recipient before opening a split pumps.
            let key = action_row(&engine, &id).and_then(|row| artifact_key(&engine, &id, &row));
            CURRENT_CANVAS_KEY.with(|k| *k.borrow_mut() = key);
        } else if id.is_empty() && CURRENT_MESSAGE.with(|m| m.borrow().is_none())
            && bridge.get_mode() != "list"
        {
            propose_chat(&engine, engine.selected_session());
        }
    }
    bridge.set_open(true);
    let keeper = crate::people_view::things::keeper_of_panel(window);
    bridge.set_from_organization(keeper.is_some());
    if let Some(org) = &keeper {
        crate::org_view::tag_document(window, org);
    }
    super::super::document::keep_by(keeper);
    history::opened(app, window);
}

/// The person opened something, so they are in the panel's pane of the
/// workspace now. Where there is none yet, it is made to the right of the one
/// they opened it from.
pub(crate) fn take_its_pane(app: &App, window: &AppWindow) {
    if window.get_surface() != "chats" {
        return;
    }
    let (opener, had) = {
        let engine = app.engine.borrow();
        let active = engine.panes().active_pane_id().to_owned();
        let opener = if engine.panes().active_is_artifact() { String::new() } else { active };
        (opener, engine.panes().find_artifact_pane().is_some())
    };
    let canvas = f64::from(window.get_workspace_width());
    let gap = f64::from(window.global::<crate::Look>().get_pane_gap());
    app.engine.borrow_mut().with_panes(|p| {
        let reader = p.open_artifact_pane(&opener);
        // Only size a new reader. A user-resized split keeps its width.
        // Below the compact header width, use workspace zoom so the
        // reader has room without changing the surrounding divider ratios.
        if !had && canvas > 0. && p.active_is_artifact()
            && p.pane_layout().iter().any(|r| r.id == reader && (canvas * r.width).round() - gap < 180.)
        {
            p.zoom_compact_reader();
        }
    });
    if !had {
        let changes = app.engine.borrow_mut().pump();
        if !changes.is_empty() {
            app.refresh_panes(window, &changes);
        }
    }
}

pub(in crate::artifact_panel) fn find_artifact(app: &App, id: &str) -> Option<Value> {
    app.engine.borrow().artifact_by_id(id)
}

pub(in crate::artifact_panel) fn open_list_item(app: &App, window: &AppWindow, id: &str) {
    let session = LIST_SESSION.with_borrow(Clone::clone);
    if !session.is_empty() && LIST_IDS.with_borrow(|ids| ids.iter().any(|listed| listed == id))
        && LIST_PAIRING.with_borrow(|p| *p == app.engine.borrow().media_pairing_for(&session))
    {
        if names_shared(id) {
            crate::people_view::things::open_beside(app, window, id);
        } else {
            open_item(app, window, id, &session, None);
        }
    }
}

enum Item {
    Native,
    Form(Value),
    Report,
    Pdf,
    Image,
    Summary(Value),
    Media(Value, clarp_presenter::artifact_panel::MediaKind),
}

/// Only an inline summary needs an owned payload to choose the route.
/// A publisher selected by a list or a message never falls back to the
/// currently focused chat, even if another Host reuses its artifact ID.
pub(crate) fn open_item(app: &App, window: &AppWindow, id: &str, session: &str, kind: Option<&str>) {
    crate::artifacts_view::cancel_pending_open(app);
    let route = {
        let engine = app.engine.borrow();
        let row = scoped_row(&engine, id, session);
        row.filter(|r| kind.is_none_or(|k| r["type"] == k)).and_then(|row| {
            if row["type"] == "native_ui" {
                return Some(Item::Native);
            }
            let has_detail = clarp_presenter::artifacts::has_artifact_detail(&row);
            match panel_route_for_artifact(&row, has_detail) {
                PanelRoute::Report => Some(Item::Report),
                // File previews and direct summaries still use bare-ID APIs.
                _ if !crate::artifacts_view::can_use_id(&engine, id, &row) => None,
                PanelRoute::Form => Some(Item::Form(row.into_owned())),
                PanelRoute::Pdf | PanelRoute::ImageFile
                    if clarp_presenter::artifact_panel::artifact_file_url(&row).is_none() =>
                    Some(Item::Summary(row.into_owned())),
                PanelRoute::Pdf => Some(Item::Pdf),
                PanelRoute::ImageFile => Some(Item::Image),
                PanelRoute::Media(kind) => Some(Item::Media(row.into_owned(), kind)),
                PanelRoute::Summary => Some(Item::Summary(row.into_owned())),
            }
        })
    };
    match route {
        Some(Item::Native) => super::super::open_native(app, window, id, session),
        Some(Item::Report) => crate::updates_view::open_report(app, window, id, session),
        Some(Item::Form(row)) => {
            show_inline_summary(app, window, &row);
            let bridge = window.global::<ArtifactPanelBridge>();
            bridge.set_form_item(crate::ArtifactItem::default());
            bridge.set_mode("form".into());
            crate::form_view::want(app, &[row]);
            super::super::refresh_form(app, window);
        }
        Some(Item::Pdf) => open_pdf(app, window, id),
        Some(Item::Image) => open_image_file(app, window, id),
        Some(Item::Summary(row)) => show_inline_summary(app, window, &row),
        Some(Item::Media(row, kind)) => {
            use clarp_presenter::artifact_panel::MediaKind;
            if matches!(kind, MediaKind::Text | MediaKind::Markdown | MediaKind::Html)
                && clarp_presenter::artifact_panel::artifact_file_url(&row).is_none()
                && let Some(body) = row["content"].as_str().filter(|body| !body.trim().is_empty())
            {
                let title = ["title", "file_name"].into_iter()
                    .find_map(|key| row[key].as_str().filter(|s| !s.is_empty())).unwrap_or(id);
                let blocks = if kind == MediaKind::Text {
                    vec![MessageBlock {
                        kind: "code".into(),
                        language: "text".into(),
                        text: body.into(),
                        ..MessageBlock::default()
                    }]
                } else {
                    let html;
                    let markdown = if kind == MediaKind::Html {
                        html = crate::updates_view::html_markdown(body);
                        html.as_str()
                    } else {
                        body
                    };
                    clarp_engine::blocks::blocks(markdown).iter()
                        .map(|block| crate::view::message_block(block, false)).collect::<Vec<_>>()
                };
                if *app.overlay.borrow() != "report" {
                    crate::commands::open_overlay(app, window, "report");
                }
                show_report(app, window, id, title, "", "file", false, false, 0,
                    ModelRc::new(VecModel::from(blocks)), "");
                let bridge = window.global::<ArtifactPanelBridge>();
                bridge.set_read_only(true);
                bridge.set_can_open_external(false);
                return;
            }
            show_inline_summary(app, window, &row);
            #[cfg(feature = "embedded-webview")]
            if clarp_presenter::artifact_panel::artifact_file_url(&row).is_some()
            {
                super::super::media::open(app, window, &row, kind);
            }
        }
        None => unavailable(app),
    }
}

pub(in crate::artifact_panel) fn step_item(app: &App, window: &AppWindow, delta: i32) {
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
