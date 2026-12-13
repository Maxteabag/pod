use std::cell::RefCell;

use clarp_engine::Engine;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::artifacts_view::{panel_row, row_owner, scoped_row, unavailable};
use crate::panel_webview::{self, PreviewBounds};
use crate::{App, AppWindow, ArtifactPanelBridge, MessageBlock, TableRow};
use super::canvas::{CanvasKey, clear_canvas_versions, init_canvas_content};
use super::citations::sync_aux_tabs;
use super::pdf::{open_image_file, open_pdf, show_inline_summary};
use super::{
    CURRENT_CANVAS_KEY,
    CURRENT_ID, CURRENT_IS_HTML, CURRENT_MESSAGE, LIST_FINGERPRINT, LIST_IDS, LIST_PAIRING, LIST_SESSION,
    MessageContext, PANEL_BOUNDS, PINNED_SOURCES, PanelRoute, clear_pdf_bridge, is_pdf_artifact,
    panel_route_for_artifact, schedule_bounds_settle, session_artifacts, sync_chat_artifacts, sync_webview,
};

/// Only Updates owns a refreshing report. A direct summary may still have a
/// Host file action, while standalone documents must never resolve a chat ID.
pub(crate) enum ReportSource<'a> {
    Host(&'a str),
    Direct(&'a str),
    Native(&'a str),
    Message(MessageContext),
}

pub(super) struct Owner<'a> {
    pub server: &'a str,
    pub origin: String,
    pub pairing: Option<clarp_engine::MediaPairing>,
    pub peer: bool,
    pub agent: &'a str,
}

impl<'a> Owner<'a> {
    fn resolve(engine: &'a Engine, id: &str, row: &Value) -> Option<Self> {
        Some(Self::from_engine(engine, row_owner(engine, id, row)?, row))
    }

    pub fn from_engine(engine: &'a Engine, owner: &'a Engine, row: &Value) -> Self {
        Self {
            server: owner.server_id(),
            origin: owner.form_event_origin(),
            pairing: owner.media_pairing_for(""),
            peer: !std::ptr::eq(owner, engine),
            agent: agent_id(engine, row["session"].as_str().unwrap_or_default()),
        }
    }

    pub fn key(&self, id: &str, row: &Value) -> Option<CanvasKey> {
        if id.is_empty()
            || row["artifact_id"].as_str() != Some(id)
            || (self.server.is_empty() && self.pairing.is_none())
            || self.origin.is_empty()
        {
            return None;
        }
        // The merged list qualifies a peer's session. A conflicting bare-ID
        // lookup cannot confer that peer's authority on a primary row.
        let session = row["session"].as_str().unwrap_or_default();
        if !session.is_empty()
            && clarp_core::all_hosts::split(session).map(|(peer, _)| peer)
                != self.peer.then_some(self.server)
        {
            return None;
        }
        let publisher = row["agent_id"].as_str().unwrap_or_default();
        Some(CanvasKey::scoped(
            &["artifact", self.server, &self.origin, session, self.agent, publisher, id],
            self.pairing.clone(),
        ))
    }
}

fn agent_id<'a>(engine: &'a Engine, session: &str) -> &'a str {
    engine.roster().find(session).map_or("", |agent| agent.agent_id.as_str())
}

fn chat_session(session: &str) -> bool {
    let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
    !local.trim().is_empty()
        && !local.starts_with('@')
        && !clarp_core::panes::is_artifact_session(local)
}

/// A pane can outlive its connection. Qualify primary chats too, since their
/// bare session and message IDs can recur on a different Host.
pub(super) fn chat_key(engine: &Engine, session: &str, message: &str) -> Option<CanvasKey> {
    if !chat_session(session) {
        return None;
    }
    let origin = clarp_core::all_hosts::split(session)
        .map_or_else(|| engine.form_event_origin(), |(server, _)| server.to_owned());
    Some(CanvasKey::scoped(
        &["message", &origin, session, agent_id(engine, session), message],
        Some(engine.media_pairing_for(session)?),
    ))
}

pub(super) fn artifact_recipient(
    engine: &Engine,
    key: &CanvasKey,
    owner: &Owner<'_>,
    id: &str,
    row: &Value,
) -> Option<String> {
    let session = row["session"].as_str()?;
    let agent = clarp_core::all_hosts::split(owner.agent).map_or(owner.agent, |(_, local)| local);
    if !chat_session(session)
        || row["agent_id"].as_str().is_some_and(|id| !id.is_empty() && id != agent)
        || owner.key(id, row).as_ref() != Some(key)
        || key.pairing.as_ref()? != &engine.media_pairing_for(session)?
    {
        return None;
    }
    Some(session.to_owned())
}

pub(super) fn message_current(engine: &Engine, key: &CanvasKey, ctx: &MessageContext) -> bool {
    chat_key(engine, &ctx.session, &ctx.message_id).as_ref() == Some(key)
}

/// Standalone files and blocks carry no chat identity. Their opener is
/// only a proposed destination and requires explicit confirmation.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Recipient {
    Source(String),
    Proposed(String, CanvasKey),
}

fn action_row<'a>(engine: &'a Engine, id: &str) -> Option<std::borrow::Cow<'a, Value>> {
    if let Some(canvas) = engine.native_canvas().filter(|c| c.id == id) {
        if engine.artifact_host_scope(&canvas.session)? != canvas.scope { return None; }
        return scoped_row(engine, id, &canvas.session).filter(|row| row["type"] == "native_ui");
    }
    panel_row(engine, id)
}

pub(super) fn recipient(engine: &Engine) -> Option<Recipient> {
    let key = CURRENT_CANVAS_KEY.with(|k| k.borrow().clone())?;
    let id = CURRENT_ID.with(|c| c.borrow().clone());
    if !id.is_empty() {
        let row = action_row(engine, &id)?;
        let owner = Owner::resolve(engine, &id, &row)?;
        return artifact_recipient(engine, &key, &owner, &id, &row).map(Recipient::Source);
    }
    CURRENT_MESSAGE.with(|m| {
        if let Some(ctx) = m.borrow().as_ref() {
            return message_current(engine, &key, ctx).then(|| Recipient::Source(ctx.session.clone()));
        }
        let (session, captured) = LOCAL_CHAT.with(|slot| slot.borrow().clone())?;
        (chat_key(engine, &session, "")? == captured).then_some(Recipient::Proposed(session, key))
    })
}

pub(super) struct HostReport {
    pub key: CanvasKey,
    pub marker: String,
    content: Option<SharedString>,
    source: SharedString,
    page: bool,
    read_only: bool,
    follows_updates: bool,
    pub live_number: Option<usize>,
    // Only a live selection can consult the Host.
    snapshot: Option<ReportOpen>,
}

thread_local! {
    static LOCAL_CHAT: RefCell<Option<(String, CanvasKey)>> = const { RefCell::new(None) };
    static HOST_REPORT: RefCell<Option<HostReport>> = const { RefCell::new(None) };
}

pub(super) fn propose_chat(engine: &Engine, session: &str) {
    LOCAL_CHAT.with(|slot| {
        *slot.borrow_mut() = chat_key(engine, session, "").map(|key| (session.to_owned(), key));
    });
}

pub(super) fn clear_binding() {
    super::external::retire();
    LOCAL_CHAT.with(|slot| slot.borrow_mut().take());
    HOST_REPORT.with(|slot| slot.borrow_mut().take());
}

fn begin_direct_view(app: &App) {
    clear_binding();
    crate::artifacts_view::cancel_pending_open(app);
    crate::updates_view::clear_current_report();
    app.engine.borrow_mut().set_artifact_in_view(None);
}

impl HostReport {
    pub fn from_row(
        owner: &Owner<'_>,
        id: &str,
        row: &Value,
        source: &SharedString,
        html: bool,
        follows_updates: bool,
    ) -> Option<Self> {
        let key = owner.key(id, row)?;
        let marker = Self::marker(row);
        let page = html || row["type"] == "html_form";
        // Most reports already carry this exact string. Research and
        // sanitized documents may display a different projection.
        let content = row["content"].as_str().map(|raw| {
            if raw == source.as_str() {
                source.clone()
            } else {
                raw.into()
            }
        });
        Some(Self {
            key,
            marker,
            content,
            source: source.clone(),
            page,
            read_only: page || clarp_presenter::artifacts::is_report(row),
            follows_updates,
            live_number: None,
            snapshot: None,
        })
    }

    fn marker(row: &Value) -> String {
        // A grant or a file destination can change without a body edit.
        let base = (&row["type"], &row["version"], &row["revision"]);
        match row["type"].as_str() {
            Some("html_form") => serde_json::to_string(&(base, &row["read_only"], &row["answer_schema"], &row["connect_origins"])),
            Some("file" | "video") => serde_json::to_string(&(base, &row["url"], &row["file_name"], &row["mime_type"], &row["updated_at"])),
            Some("directory") => serde_json::to_string(&(base, &row["root"], &row["relative_path"])),
            Some("workflow_run") => serde_json::to_string(&(base, &row["run_url"])),
            _ => serde_json::to_string(&base),
        }.unwrap()
    }

    pub fn matches(&self, key: &CanvasKey, row: &Value) -> bool {
        self.key == *key
            && self.marker == Self::marker(row)
            && self.content.as_ref().map(|text| text.as_str()) == row["content"].as_str()
    }

    fn current(&self, app: &App, id: &str) -> bool {
        let engine = app.engine.borrow();
        let Some(row) = panel_row(&engine, id) else {
            return false;
        };
        Owner::resolve(&engine, id, &row)
            .and_then(|owner| owner.key(id, &row))
            .is_some_and(|key| self.matches(&key, &row))
    }

    pub fn follows(&self, source: &SharedString) -> bool {
        self.follows_updates && self.snapshot.is_none() && self.source == *source
    }
}

pub(crate) fn can_refresh_report(window: &AppWindow, id: &str) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.get_open()
        && bridge.get_mode() == "report"
        && !bridge.get_dirty()
        && !id.is_empty()
        && CURRENT_ID.with(|c| c.borrow().as_str() == id)
        && HOST_REPORT.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|r| r.follows(&bridge.get_source_text()))
        })
}

/// A live revision can change its text without changing its recipient.
/// A removed or reassigned row cannot replace a mounted report.
pub(crate) fn report_owner_current(app: &App, id: &str) -> bool {
    let engine = app.engine.borrow();
    let Some(row) = panel_row(&engine, id) else { return false; };
    let Some(owner) = Owner::resolve(&engine, id, &row) else { return false; };
    let Some(key) = owner.key(id, &row) else { return false; };
    HOST_REPORT.with(|slot| slot.borrow().as_ref().is_some_and(|r| r.key == key))
}

pub(crate) fn report_is_current(app: &App, window: &AppWindow, id: &str) -> bool {
    can_refresh_report(window, id)
        && crate::updates_view::current_report() == id
        && HOST_REPORT.with(|slot| slot.borrow().as_ref().is_some_and(|r| r.current(app, id)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReportOpen {
    Page,
    Host,
    LocalCopy,
    Unavailable,
}

impl HostReport {
    pub fn action(&self, current: bool, dirty: bool) -> ReportOpen {
        if let Some(action) = self.snapshot {
            action
        } else if dirty && !self.page {
            ReportOpen::LocalCopy
        } else if !current || dirty {
            ReportOpen::Unavailable
        } else if self.page {
            ReportOpen::Page
        } else {
            ReportOpen::Host
        }
    }

    pub fn select(&mut self, number: Option<usize>, html: bool, current: bool) -> bool {
        let live =
            number.is_some() && number == self.live_number && self.follows_updates && current;
        self.snapshot = if live {
            None
        } else if html {
            Some(ReportOpen::Unavailable)
        } else {
            Some(ReportOpen::LocalCopy)
        };
        live
    }
}

pub(super) fn host_action(app: &App, id: &str, bridge: &ArtifactPanelBridge<'_>) -> ReportOpen {
    HOST_REPORT.with(|slot| {
        let slot = slot.borrow();
        let Some(report) = slot.as_ref() else {
            return ReportOpen::Unavailable;
        };
        let dirty = bridge.get_dirty();
        let live = !dirty
            && report.snapshot.is_none()
            && report.source == bridge.get_source_text()
            && (!report.follows_updates || crate::updates_view::current_report() == id)
            && report.current(app, id);
        report.action(live, dirty)
    })
}

/// An edit or historical version can differ from the Host at click time.
/// Pin the issuing row *then* so a replacement during disk I/O still cancels
/// it. Live opens also need the original mounted bytes at handoff, even if
/// the user started editing after the click.
pub(super) fn report_copy_marker(
    engine: &Engine,
    id: &str,
    key: &CanvasKey,
    verify_live: bool,
) -> Option<String> {
    let row = panel_row(engine, id)?;
    let owner = row_owner(engine, id, &row)?;
    if owner.artifact_hydration(id) == clarp_engine::Hydration::Gone
        || Owner::from_engine(engine, owner, &row)
            .key(id, &row)
            .as_ref()
            != Some(key)
    {
        return None;
    }
    HOST_REPORT.with_borrow(|slot| {
        let report = slot.as_ref()?;
        if report.key != *key
            || (report.follows_updates && crate::updates_view::current_report() != id)
        {
            return None;
        }
        if verify_live {
            return (report.snapshot.is_none() && report.matches(key, &row))
                .then(|| report.marker.clone());
        }
        Some(HostReport::marker(&row))
    })
}

/// A saved edit is local even when it is the last entry. Only the exact
/// mounted revision can restore the live page and its numbered links.
pub(super) fn select_snapshot(
    app: &App,
    window: &AppWindow,
    number: Option<usize>,
    html: bool,
) -> bool {
    let id = CURRENT_ID.with(|c| c.borrow().clone());
    let Some((live, can_open, read_only)) = HOST_REPORT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let report = slot.as_mut()?;
        let current = number.is_some()
            && number == report.live_number
            && crate::updates_view::current_report() == id
            && report.current(app, &id);
        let live = report.select(number, html, current);
        Some((
            live,
            report.action(current, false) != ReportOpen::Unavailable,
            html || report.read_only,
        ))
    }) else {
        return false;
    };
    let bridge = window.global::<ArtifactPanelBridge>();
    let report = window.global::<crate::ReportBridge>();
    bridge.set_browser(live && report.get_browser());
    bridge.set_read_only(read_only);
    if read_only {
        bridge.set_editing(false);
    }
    bridge.set_can_open_external(can_open);
    bridge.set_links(if live { report.get_links() } else { 0 });
    live
}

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
    begin_direct_view(app);
    LIST_SESSION.with_borrow_mut(|s| *s = session.to_owned());
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    let name = if session.is_empty() {
        String::new()
    } else {
        app.engine.borrow().chat_name(session)
    };
    let prior_index = window.global::<ArtifactPanelBridge>().get_current_index();
    let bridge = window.global::<ArtifactPanelBridge>();
    super::reader::reset(&bridge);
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
    let file = matches!(bridge.get_mode().as_str(), "pdf" | "image");
    if !bridge.get_open() || !file {
        super::pdf::cancel_open();
    }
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
            let key = action_row(&engine, &id).and_then(|row| {
                Owner::resolve(&engine, &id, &row)?.key(&id, &row)
            });
            CURRENT_CANVAS_KEY.with(|k| *k.borrow_mut() = key);
        } else if id.is_empty() && CURRENT_MESSAGE.with(|m| m.borrow().is_none())
            && bridge.get_mode() != "list"
        {
            propose_chat(&engine, engine.selected_session());
        }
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
    app.engine.borrow().artifact_by_id(id)
}

pub(super) fn open_list_item(app: &App, window: &AppWindow, id: &str) {
    let session = LIST_SESSION.with_borrow(Clone::clone);
    if !session.is_empty() && LIST_IDS.with_borrow(|ids| ids.iter().any(|listed| listed == id))
        && LIST_PAIRING.with_borrow(|p| *p == app.engine.borrow().media_pairing_for(&session))
    {
        open_item(app, window, id, &session, None);
    }
}

enum Item {
    Native,
    Report,
    Pdf,
    Image,
    Summary(Value),
}

/// Only an inline summary needs an owned payload to choose the route.
/// A publisher selected by a list or a message never falls back to the
/// currently focused chat, even if another Host reuses its artifact ID.
pub(super) fn open_item(app: &App, window: &AppWindow, id: &str, session: &str, kind: Option<&str>) {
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
                PanelRoute::Pdf => Some(Item::Pdf),
                PanelRoute::ImageFile => Some(Item::Image),
                PanelRoute::Summary => Some(Item::Summary(row.into_owned())),
            }
        })
    };
    match route {
        Some(Item::Native) => super::open_native(app, window, id, session),
        Some(Item::Report) => crate::updates_view::open_report(app, window, id, session),
        Some(Item::Pdf) => open_pdf(app, window, id),
        Some(Item::Image) => open_image_file(app, window, id),
        Some(Item::Summary(row)) => show_inline_summary(app, window, &row),
        None => unavailable(app),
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
    show_sourced_report(
        app,
        window,
        ReportSource::Direct(artifact_id),
        title,
        summary,
        kind,
        html,
        browser,
        links,
        blocks,
        raw_source,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn show_sourced_report(
    app: &App,
    window: &AppWindow,
    source_kind: ReportSource<'_>,
    title: &str,
    summary: &str,
    kind: &str,
    html: bool,
    browser: bool,
    links: i32,
    blocks: ModelRc<MessageBlock>,
    raw_source: &str,
) {
    if matches!(source_kind, ReportSource::Host("") | ReportSource::Native("")) {
        return;
    }
    let follows_updates = matches!(source_kind, ReportSource::Host(_));
    let native = matches!(source_kind, ReportSource::Native(_));
    if follows_updates {
        clear_binding();
    } else {
        begin_direct_view(app);
    }
    let (artifact_id, message) = match source_kind {
        ReportSource::Host(id) | ReportSource::Direct(id) | ReportSource::Native(id) => (id, None),
        ReportSource::Message(ctx) => ("", Some(ctx)),
    };
    CURRENT_ID.with(|c| *c.borrow_mut() = artifact_id.to_owned());
    CURRENT_IS_HTML.with(|h| h.set(html));
    let source = SharedString::from(raw_source);
    let mut network_access_info = String::new();
    let mut binding = None;
    if !native && !artifact_id.is_empty() {
        let engine = app.engine.borrow();
        if let Some(row) = panel_row(&engine, artifact_id)
            && let Some(owner) = Owner::resolve(&engine, artifact_id, &row)
        {
            network_access_info =
                crate::form_server::validated_origins(&row["connect_origins"]).join(", ");
            binding = HostReport::from_row(
                &owner,
                artifact_id,
                &row,
                &source,
                html || browser,
                follows_updates,
            );
        }
    }
    let key = if let Some(host) = binding.as_ref() {
        host.key.clone()
    } else if let Some(ctx) = &message {
        chat_key(&app.engine.borrow(), &ctx.session, &ctx.message_id).unwrap_or_else(CanvasKey::local)
    } else {
        CanvasKey::local()
    };
    let is_message = message.is_some();
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = message);
    let badge = if !kind.is_empty() {
        kind.to_ascii_uppercase()
    } else if html {
        "HTML".into()
    } else {
        "REPORT".into()
    };
    let bridge = window.global::<ArtifactPanelBridge>();
    super::reader::reset(&bridge);
    bridge.set_aux_tab("canvas".into());
    bridge.set_mode(if native { "native_ui" } else { "report" }.into());
    bridge.set_tab("preview".into());
    bridge.set_kind(badge.into());
    // i18n: Artifact viewer, default title for a report without its own heading
    bridge.set_title(if title.is_empty() { clarp_core::tr!("Report").into() } else { title.into() });
    bridge.set_subtitle(summary.into());
    bridge.set_has_source(!raw_source.is_empty());
    bridge.set_source_text(source.clone());
    bridge.set_copy_text(source);
    let bound = follows_updates && binding.is_some();
    bridge.set_browser(bound && browser);
    bridge.set_can_open_external(
        !native && (binding.is_some() || (artifact_id.is_empty() && !raw_source.is_empty())),
    );
    bridge.set_read_only(native || html || binding.as_ref().is_some_and(|host| host.read_only));
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    bridge.set_network_access_info(network_access_info.into());
    bridge.set_links(if bound { links } else { 0 });
    bridge.set_can_save_artifact(is_message);
    bridge.set_saved_artifact(false);
    if bridge.get_blocks() != blocks {
        bridge.set_blocks(blocks);
    }
    let marker = binding
        .as_ref()
        .map(|r| r.marker.clone())
        .unwrap_or_default();
    let page = binding.as_ref().is_some_and(|r| r.page) || html;
    let number = init_canvas_content(&bridge, key, marker, page);
    if let Some(mut host) = binding {
        host.live_number = number;
        HOST_REPORT.with(|slot| *slot.borrow_mut() = Some(host));
    }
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
    begin_direct_view(app);
    CURRENT_ID.with(|c| c.borrow_mut().clear());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    let is_code = block.kind == "code";
    let bridge = window.global::<ArtifactPanelBridge>();
    super::reader::reset(&bridge);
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
        init_canvas_content(&bridge, CanvasKey::local(), String::new(), false);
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
        init_canvas_content(&bridge, CanvasKey::local(), String::new(), false);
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
    let attached = {
        let engine = app.engine.borrow();
        session_artifacts(engine.update_artifacts(), &session)
            .find(|a| {
                a.get("message_id").and_then(Value::as_str) == Some(message_id)
                    && (is_pdf_artifact(a)
                        || a.as_object().is_some_and(clarp_core::text::artifact_is_viewable_report)
                        || matches!(a.get("type").and_then(Value::as_str), Some("native_ui" | "plan" | "code_change" | "data" | "release" | "html_form")))
            })
            .and_then(|art| art.get("artifact_id").and_then(Value::as_str))
            .map(str::to_owned)
    };
    if let Some(id) = attached {
        open_item(app, window, &id, &session, None);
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
    show_sourced_report(
        app,
        window,
        ReportSource::Message(MessageContext {
            session,
            message_id: message_id.to_owned(),
            markdown: raw.clone(),
        }),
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
    crate::updates_view::clear_current_report();
    let bridge = window.global::<ArtifactPanelBridge>();
    super::reader::reset(&bridge);
    if bridge.get_open() {
        bridge.set_open(false);
    }
    if bridge.get_mode() == "native_ui" {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().close_native_canvas();
        }
        crate::native_ui::clear(window);
        bridge.set_mode("list".into());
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
    bridge.set_browser(false);
    bridge.set_links(0);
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
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    PINNED_SOURCES.with(|s| *s.borrow_mut() = None);
    LIST_PAIRING.with_borrow_mut(Option::take);
    LIST_IDS.with_borrow_mut(Vec::clear);
    LIST_SESSION.with_borrow_mut(String::clear);
    LIST_FINGERPRINT.with(|fp| fp.borrow_mut().clear());
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_focused(false);
    bridge.set_report_offset(0.0);
    PANEL_BOUNDS.with(|b| b.set(PreviewBounds::default()));
    panel_webview::teardown();
}

/// Closes the side panel (and its workspace Artifact pane) and clears `"report"` / `"block"` overlay if active.
pub fn close(app: &App, window: &AppWindow) {
    crate::artifacts_view::cancel_pending_open(app);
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
            crate::artifacts_view::cancel_pending_open(&app);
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

