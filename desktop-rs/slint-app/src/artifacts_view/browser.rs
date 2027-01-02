//! Opening artifacts in the panel or browser, HTML form serving, and whole-artifact hydration.

use std::time::Duration;

use clarp_core::tr;
use serde_json::Value;
use slint::{ComponentHandle, SharedString};

use crate::{App, AppWindow};

use super::downloads::{download, open_directory};
use super::navigation::{RETURN_TO_CHAT, toggles};
use super::*;

/// A card's action (Enter on the selected card, or a click).
pub fn open(app: &App, window: &AppWindow, id: &str) {
    cancel_pending_open(app);
    if crate::people_view::things::open(app, window, id) {
        return;
    }
    // A failed turn's card: its buttons and Details.
    if crate::turn_error_view::open(app, window, id) {
        return;
    }
    if id.starts_with("receipt:") {
        show_decision(app, id);
        return;
    }
    if toggles(id) {
        toggle_live(app, id);
        return;
    }
    open_card(app, window, id, None);
}

/// A book or library has already selected a Host. Re-read just that row,
/// including when the card has been hydrated since the list was drawn.
pub(crate) fn open_row(app: &App, window: &AppWindow, id: &str, row: Value) {
    cancel_pending_open(app);
    if row["artifact_id"] != id {
        unavailable(app);
        return;
    }
    let session = row["session"].as_str().unwrap_or_default();
    let kind = row["type"].as_str().unwrap_or_default();
    open_card(app, window, id, Some((session, kind)));
}

/// What the card `id` of an organization's artifact opens: whoever reads or
/// plays it has the version it is now.
pub(crate) fn open_version(app: &App, window: &AppWindow, id: &str, version: &str) {
    open_card(app, window, id, Some((version, "")));
}

pub(crate) fn open_version_in_browser(app: &App, _: &AppWindow, id: &str, version: &str) {
    if !open_page(app, version, version) {
        open_in_browser_failed(app, id);
    }
}

fn open_in_browser_failed(app: &App, id: &str) {
    // i18n: artifact card status, after asking to open something in the browser that is no web page
    app.engine.borrow_mut().set_artifact_status(id, &tr!("This isn’t a page."));
    pump();
}

fn card_row<'a>(
    app: &App, engine: &'a Engine, id: &str, target: Option<(&str, &str)>,
) -> Option<Cow<'a, Value>> {
    if names_shared(id) {
        return engine.artifact_row(target.map_or(id, |(version, _)| version));
    }
    if let Some((session, kind)) = target {
        return scoped_row(engine, id, session).filter(|r| r["type"] == kind);
    }
    let session = app.active_session();
    if !session.is_empty() && engine.library_artifact(id, &session).is_some() {
        return scoped_row(engine, id, &session);
    }
    // A click from a different pane may still have one unambiguous owner.
    // A stale card in the active chat cannot confer its ID on a different row.
    let row = engine.artifact_row(id)?;
    if row["session"] != session.as_str() && card_item(app, id).is_some() {
        return None;
    }
    Some(row)
}

pub(super) fn open_card(app: &App, window: &AppWindow, id: &str, target: Option<(&str, &str)>) {
    // What the viewer calls it. Its card says how opening it went.
    let shown = target.map(|(session, _)| session).filter(|session| names_shared(session)).unwrap_or(id);
    let action = {
        let engine = app.engine.borrow();
        card_row(app, &engine, id, target).and_then(|row| {
            if matches!(row["type"].as_str(), Some("file" | "video" | "audio" | "directory"))
                && !can_use_id(&engine, shown, &row)
            {
                return None;
            }
            let session = text(&row, "session");
            if crate::playback::native_video_cards() && row["type"] == "video"
                && let Some(request) = media::request_for_row(&engine, &row)
            {
                return Some((session, CardAction::Video(request)));
            }
            if row["type"] == "audio" && media::request_for_row(&engine, &row).is_some() {
                return Some((session, CardAction::Audio));
            }
            let action = card_action(row, clarp_core::prefs::in_panel_webview_enabled(engine.settings()));
            Some((session, action))
        })
    };
    let Some((session, action)) = action else {
        unavailable(app);
        return;
    };
    let moved = *app.artifact_cursor.borrow() != id;
    *app.artifact_cursor.borrow_mut() = id.to_owned();
    let viewer = matches!(action, CardAction::Native | CardAction::Report | CardAction::Canvas(_));
    let return_to_chat = window.get_surface() == "chats"
        && window.get_overlay() != crate::publications_view::OVERLAY;
    match action {
        CardAction::Hydrate => {
            if !await_whole(app, window, id, &session, Then::Open) {
                unavailable(app);
            }
        }
        CardAction::Native => crate::artifact_panel::open_native(app, window, id, &session),
        CardAction::Report => crate::updates_view::open_report(app, window, shown, &session),
        CardAction::Browser => {
            if let Some(url) = page_url(app, shown, &session, false) {
                eprintln!("clarp-slint: opening {id} in the browser (pid {}); window {}", std::process::id(), window_state(window));
                crate::view::open_page(&url);
                watch_window(id);
            } else {
                unavailable(app);
            }
        }
        CardAction::Handoff => crate::handoff_view::open(app, window, id),
        CardAction::Focus => app.focus_transcript(),
        CardAction::Select => {}
        CardAction::Canvas(row) => crate::artifact_panel::open_artifact_row(app, window, shown, row),
        CardAction::DownloadVideo(row) => {
            let of_card = names_shared(id).then(|| app.engine.borrow().artifact_by_id(id)).flatten();
            download(app, &of_card.unwrap_or(row), "video");
        }
        CardAction::Directory(row) => open_directory(app, &row),
        CardAction::Link(url) => crate::open_link(&url),
        CardAction::Video(request) => media::open_video(app, window, id, request),
        CardAction::Audio => {
            media::quick(app, id, shown, window.get_surface() == "artifacts");
            if !moved { return; }
        }
    }
    if viewer && window.get_overlay() == "report" {
        RETURN_TO_CHAT.with(|r| r.set(return_to_chat));
    }
    app.refresh(&[Change::Updates]);
}

/// Choose the action while borrowing the library row. Reports and forms
/// never need to carry the complete payload past this borrow.
enum CardAction {
    Hydrate,
    Handoff,
    Native,
    Report,
    Browser,
    Focus,
    Select,
    Canvas(Value),
    DownloadVideo(Value),
    Directory(Value),
    Link(String),
    Audio,
    Video(crate::playback::Request),
}

fn card_action(row: Cow<'_, Value>, embedded: bool) -> CardAction {
    use CardAction::*;
    match row.get("type").and_then(Value::as_str).unwrap_or_default() {
        "native_ui" => Native,
        "html_form" if !clarp_core::artifact_summary::complete(&row) => Hydrate,
        "html_form" | "html_report" if row["content"].as_str().is_none_or(|html| html.trim().is_empty()) =>
            Canvas(row.into_owned()),
        // A cached inline hint can outlive a primary Host switch. Only the
        // selected page can decide whether to launch a browser on this click.
        "html_form" | "html_report" if (row["type"] == "html_form" && !is_report(&row))
            || row["content"].as_str().is_some_and(rich_html) => {
            if embedded { Report } else { Browser }
        }
        "decision" | "question" => Focus,
        "browser_handoff" if row["status"] == "active" => Handoff,
        // The card already shows all there is, and offers nothing to open.
        "countdown" | "browser_handoff" => Select,
        // The folder of somebody else is on their computer.
        "directory" if row["session"].as_str().is_some_and(names_shared) => Select,
        "directory" => Directory(row.into_owned()),
        "video" if host_path(&text(&row, "url")).is_some() => DownloadVideo(row.into_owned()),
        "workflow_run" if text(&row, "run_url").starts_with("https://github.com/") => Link(text(&row, "run_url")),
        "plan" if clarp_core::artifact_summary::plan_marker(&row).is_some() => Report,
        "plan" | "code_change" | "data" | "release" if clarp_presenter::artifacts::has_artifact_detail(&row) => Report,
        _ if row.as_object().is_some_and(clarp_core::text::artifact_is_viewable_report) => Report,
        // Reuse the library viewer for file previews, render specs and
        // summary-only cards, including publication kinds added by newer Hosts.
        _ => Canvas(row.into_owned()),
    }
}

/// Whether the window is shown, for the log around a browser open.
fn window_state(window: &AppWindow) -> String {
    let w = window.window();
    format!("visible={} minimized={} maximized={} fullscreen={}", w.is_visible(), w.is_minimized(), w.is_maximized(), w.is_fullscreen())
}

/// The window two seconds after a page opened, to tell a hidden or
/// minimized window from one the compositor took out of view.
fn watch_window(id: &str) {
    let id = id.to_owned();
    slint::Timer::single_shot(Duration::from_secs(2), move || {
        if let Some(window) = crate::window() {
            eprintln!("clarp-slint: 2 s after opening {id}: window {}", window_state(&window));
        }
    });
}

/// Whether HTML would lose much as Markdown: pictures, styling, scripts,
/// tables, media or frames. Case-insensitive, without copying the page.
pub fn rich_html(html: &str) -> bool {
    const TAGS: &[&str] = &["img", "style", "script", "svg", "canvas", "video", "audio", "iframe", "table", "link", "picture"];
    let bytes = html.as_bytes();
    html.match_indices('<').any(|(at, _)| {
        let rest = &bytes[at + 1..];
        TAGS.iter().any(|tag| {
            rest.len() > tag.len()
                && rest[..tag.len()].eq_ignore_ascii_case(tag.as_bytes())
                && !rest[tag.len()].is_ascii_alphanumeric()
        })
    })
}

thread_local! {
    /// rich_html per report and version, as cards are built on every refresh.
    static RICH: std::cell::RefCell<std::collections::HashMap<String, bool>> = std::cell::RefCell::default();
}

/// The origins a form or report may reach (Host contract 59): top-level,
/// as both list representations have it (flat-v1 has no `payload`).
#[cfg(test)]
pub(super) fn network_grant(artifact: &Value) -> Value {
    artifact.get("connect_origins").cloned().unwrap_or(Value::Null)
}

/// What O on an html_form does: a form, or a report with pictures or
/// layout, opens in the browser; a plain report in Clarp's preview.
pub(super) fn opens_in_browser(artifact: &Value) -> bool {
    if !is_report(artifact) {
        return true;
    }
    // A peer can publish a different page at the same ID, version and time.
    let key = serde_json::to_string(&[
        &artifact["host"], &artifact["session"], &artifact["agent_id"], &artifact["artifact_id"],
        &artifact["version"], &artifact["updated_at"],
    ]).unwrap();
    if let Some(rich) = RICH.with(|r| r.borrow().get(&key).copied()) {
        return rich;
    }
    // Not read yet (a summary row): decided when it opens, not cached.
    if artifact.get("content").is_none() {
        return false;
    }
    let rich = rich_html(artifact.get("content").and_then(Value::as_str).unwrap_or_default());
    RICH.with(|r| r.borrow_mut().insert(key, rich));
    rich
}

pub(super) fn starts_with_svg(trimmed: &str) -> bool {
    trimmed.as_bytes().get(..4).is_some_and(|start| start.eq_ignore_ascii_case(b"<svg"))
}

/// Serves an HTML form, HTML report, or standalone SVG artifact on the local
/// loopback `form_server` and returns its URL (never exposing Host auth tokens).
pub fn serve_html_url(app: &App, id: &str) -> Option<String> {
    let session = crate::updates_view::current_report_session(id)?;
    page_url(app, id, &session, true)
}

fn page_url(app: &App, id: &str, session: &str, embedded: bool) -> Option<String> {
    let result = {
        let mut engine = app.engine.borrow_mut();
        let row = scoped_row(&engine, id, session)?;
        let kind = row.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind == "native_ui" || (kind == "html_form" && !clarp_core::artifact_summary::complete(&row)) {
            return None;
        }
        let trimmed = row.get("content").and_then(Value::as_str)?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let svg = starts_with_svg(trimmed);
        if !matches!(kind, "html_form" | "html_report") && !svg
            && !(matches!(kind, "document" | "research" | "file" | "report") && clarp_core::text::looks_like_html_report(trimmed))
        {
            return None;
        }
        let context = page_context(&engine, id, &row)?;
        if context.interactive {
            if embedded && crate::panel_webview::is_alive()
                && let Some(url) = crate::form_server::cached_url(id, row["content"].as_str()?, &context)
                && crate::panel_webview::displays(&url)
            {
                return Some(url);
            }
            // Opening a journal mutates the engine. Do not hold the row or a
            // copy of the whole page across it. The mutation is synchronous.
            let version = &context.version;
            drop(row);
            let events = match engine.open_owned_form_events(id, version) {
                Ok(value) => value.map(|(store, key)| crate::form_server::Events {
                    store, key, origin: context.owner.clone(),
                }),
                Err(error) => {
                    eprintln!("clarp-slint: the form's event log is unavailable: {error}");
                    // i18n: form card status: the form's event recording failed; {} is the error
                    engine.set_artifact_status(id, &tr!("Event log: {}", error));
                    None
                }
            };
            let current = scoped_row(&engine, id, session)?;
            if page_context(&engine, id, &current)? != context {
                return None;
            }
            crate::form_server::serve(id, &current, context, false, events)
        } else {
            let in_panel = embedded && context.sealed;
            crate::form_server::serve(id, &row, context, svg, None).map(|url| crate::form_server::stands(url, in_panel))
        }
    };
    match result {
        Ok(url) => Some(url),
        Err(error) => {
            eprintln!("clarp-slint: {error}");
            // i18n: artifact card status: the form or report did not open; {} is the reason
            set_status(&mut app.engine.borrow_mut(), session, id, &tr!("Not opened: {}", error), true);
            None
        }
    }
}

/// An HTML report's whole page in a new browser window, whatever O does
/// with it: a read-only html_form, or a document or research written in
/// HTML, on the bridge-free report page. A form opens with its events and grants.
pub fn open_in_browser(app: &App, id: &str) -> bool {
    open_browser_for(app, id, None)
}

pub(super) fn open_browser_for(app: &App, id: &str, target: Option<(&str, &str)>) -> bool {
    cancel_pending_open(app);
    if crate::people_view::things::own(id).is_some() {
        return open_page(app, id, id);
    }
    if names_shared(id) {
        return crate::people_view::things::open_in_browser(app, id);
    }
    let (session, incomplete) = {
        let engine = app.engine.borrow();
        let Some(row) = card_row(app, &engine, id, target) else { return false };
        let incomplete = row["type"] == "html_form" && !clarp_core::artifact_summary::complete(&row);
        (text(&row, "session"), incomplete)
    };
    if incomplete {
        let Some(window) = crate::window() else { return false };
        if !await_whole(app, &window, id, &session, Then::Browser) {
            return false;
        }
        app.refresh(&[Change::Updates]);
        return true;
    }
    open_page(app, id, &session)
}

pub(crate) fn open_report_in_browser(app: &App, id: &str) -> bool {
    let Some(session) = crate::updates_view::current_report_session(id) else { return false };
    cancel_pending_open(app);
    open_page(app, id, &session)
}

fn open_page(app: &App, id: &str, session: &str) -> bool {
    let Some(url) = page_url(app, id, session, false) else {
        eprintln!("clarp-slint: {id} has no available HTML page to open");
        return false;
    };
    eprintln!("clarp-slint: opening {id} in the browser (pid {})", std::process::id());
    crate::view::open_page(&url);
    watch_window(id);
    true
}

/// B, or Ctrl+K's "Open in browser": the report on screen in Clarp's
/// viewer, else the selected card, else the latest HTML report on screen.
pub fn open_in_browser_here(app: &App, window: &AppWindow) -> bool {
    let panel = window.global::<crate::ArtifactPanelBridge>();
    if panel.get_open() && panel.get_mode() == "native_ui" {
        return false;
    }
    if window.get_overlay() == "report" || (panel.get_open() && panel.get_mode() == "report") {
        return crate::artifact_panel::open_panel_browser(app, window);
    }
    if let Some(id) = selected(app) {
        return open_in_browser(app, &id);
    }
    let engine = app.engine.borrow();
    let html = |id: &String| card_row(app, &engine, id, None).is_some_and(|a| {
        let content = a.get("content").and_then(Value::as_str).unwrap_or_default();
        match text(&a, "type").as_str() {
            "html_form" => is_report(&a),
            "html_report" => true,
            "document" | "research" => clarp_core::text::looks_like_html_report(content),
            _ => false,
        }
    });
    let latest = on_screen(app).into_iter().rev().find(html);
    drop(engine);
    match latest {
        Some(id) => open_in_browser(app, &id),
        None => false,
    }
}

/// What to do with a card once its body is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Open,
    Browser,
}

fn set_status(engine: &mut Engine, session: &str, id: &str, message: &str, failed: bool) {
    if !session.is_empty() {
        engine.set_selected_artifact_status(session, id, message, failed);
    } else if failed {
        engine.set_artifact_problem(id, message);
    } else {
        engine.set_artifact_status(id, message);
    }
}

/// The selection stays pinned until its callback runs. A new selection,
/// dismissal or owner change revokes the pending callback, including an
/// already queued open on the same artifact id.
struct PendingOpen {
    id: String,
    session: String,
    publisher: String,
    surface: SharedString,
    overlay: SharedString,
    chat: Option<(SharedString, String)>,
    then: Then,
    context: FormContext,
    marker: Option<clarp_core::artifact_summary::ContentMarker>,
    scheduled: std::cell::Cell<bool>,
}

impl PendingOpen {
    fn on_screen(&self, app: &App, window: &AppWindow) -> bool {
        window.get_surface() == self.surface && window.get_overlay() == self.overlay
            && (self.overlay != crate::publications_view::OVERLAY
                || crate::publications_view::session() == self.session)
            && self.chat.as_ref().is_none_or(|(pane, session)| {
                app.active_id() == *pane && app.active_session() == *session
            })
    }

    fn hydration(&self, engine: &Engine) -> clarp_engine::Hydration {
        if self.session.is_empty() {
            return engine.artifact_hydration(&self.id);
        }
        engine.selected_report_row(&self.session, &self.id)
            .map_or(clarp_engine::Hydration::Gone, |(_, state, _)| state)
    }

    fn current(&self, engine: &Engine) -> bool {
        let Some(row) = scoped_row(engine, &self.id, &self.session) else { return false };
        if row["type"] != "html_form"
            || (!self.publisher.is_empty() && row["agent_id"] != self.publisher)
            || page_identity(engine, &self.id, &row).as_ref() != Some(&self.context)
        {
            return false;
        }
        match (&self.marker, clarp_core::artifact_summary::content_marker(&row)) {
            (Some(marker), Some(now)) => {
                marker.version == now.version && marker.updated_at == now.updated_at
                    && marker.bytes.zip(now.bytes).is_none_or(|(a,b)| a == b)
                    && marker.sha256.as_ref().zip(now.sha256.as_ref()).is_none_or(|(a,b)| a == b)
            }
            (Some(marker), None) => {
                if let Some(hash) = &marker.sha256 {
                    row["content"].as_str().is_some_and(|text| clarp_core::artifact_summary::sha256_hex(text) == *hash)
                } else {
                    row["updated_at"].as_i64() == Some(marker.updated_at)
                }
            }
            (None, _) => true,
        }
    }

    fn release(&self, app: &App, clear: bool) {
        let mut engine = app.engine.borrow_mut();
        engine.release_artifact_for_owner(&self.id, &self.context.owner, self.context.pairing.as_ref());
        let same_owner = clear && scoped_row(&engine, &self.id, &self.session)
            .and_then(|row| row_owner(&engine, &self.id, &row))
            .is_some_and(|owner| {
                owner.form_event_origin() == self.context.owner
                    && owner.media_pairing_for("") == self.context.pairing
            });
        if same_owner {
            set_status(&mut engine, &self.session, &self.id, "", false);
        }
    }
}

thread_local! {
    static AWAITING: std::cell::RefCell<Option<std::rc::Rc<PendingOpen>>> = const { std::cell::RefCell::new(None) };
}

pub fn cancel_pending_open(app: &App) {
    media::cancel_video_open();
    crate::people_view::things::give_up(app);
    if let Some(previous) = AWAITING.with(|slot| slot.borrow_mut().take()) {
        previous.release(app, true);
    }
}

/// Observe pane switches even while the body is still in flight. Returning
/// to the original chat later must not revive a superseded selection.
pub(crate) fn cancel_hidden_open(app: &App, window: &AppWindow) {
    media::cancel_hidden_video(app, window);
    if AWAITING.with_borrow(|slot| slot.as_ref().is_some_and(|p| !p.on_screen(app, window))) {
        cancel_pending_open(app);
    }
}

fn await_whole(app: &App, window: &AppWindow, id: &str, session: &str, then: Then) -> bool {
    let pending = {
        let engine = app.engine.borrow();
        let Some(row) = scoped_row(&engine, id, session) else { return false };
        let Some(context) = page_identity(&engine, id, &row) else { return false };
        let surface = window.get_surface();
        let overlay = window.get_overlay();
        PendingOpen {
            id: id.to_owned(),
            session: session.to_owned(),
            publisher: row["agent_id"].as_str().unwrap_or_default().to_owned(),
            chat: (surface == "chats" && overlay.is_empty())
                .then(|| (app.active_id(), app.active_session().to_string())),
            surface,
            overlay,
            then,
            context,
            marker: clarp_core::artifact_summary::content_marker(&row),
            scheduled: std::cell::Cell::new(false),
        }
    };
    cancel_pending_open(app);
    AWAITING.with(|a| *a.borrow_mut() = Some(std::rc::Rc::new(pending)));
    let state = if session.is_empty() {
        app.engine.borrow_mut().need_artifact(id)
    } else {
        app.engine.borrow_mut().need_selected_artifact(session, id)
    };
    if matches!(state, clarp_engine::Hydration::Loading | clarp_engine::Hydration::Omitted) {
        if then == Then::Open {
            crate::panel_webview::prepare_when(|app, window| {
                let engine = app.engine.borrow();
                AWAITING.with_borrow(|slot| slot.as_ref().is_some_and(|pending| {
                    pending.then == Then::Open
                        && pending.on_screen(app, window)
                        && pending.current(&engine)
                }))
            });
        }
        // i18n: Native artifact view. Progress status when opening an item.
        set_status(&mut app.engine.borrow_mut(), session, id, &tr!("Loading…"), false);
    }
    true
}

pub fn settle_hydration(app: &App) {
    media::settle_video_open(app);
    use clarp_engine::Hydration;
    let Some(pending) = AWAITING.with(|a| a.borrow().clone()) else { return; };
    if !crate::window().is_some_and(|w| pending.on_screen(app, &w))
        || !pending.current(&app.engine.borrow())
    {
        cancel_pending_open(app);
        return;
    }
    if pending.scheduled.get() { return; }
    let state = pending.hydration(&app.engine.borrow());
    match state {
        Hydration::Loading | Hydration::Omitted => {}
        Hydration::Ready => {
            pending.scheduled.set(true);
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(app) = crate::app() else { return };
                if !AWAITING.with(|slot| slot.borrow().as_ref().is_some_and(|next| std::rc::Rc::ptr_eq(next, &pending))) {
                    return;
                }
                AWAITING.with(|a| a.borrow_mut().take());
                let Some(window) = crate::window() else {
                    pending.release(&app, true);
                    return;
                };
                let ready = {
                    let engine = app.engine.borrow();
                    pending.on_screen(&app, &window) && pending.current(&engine)
                        && pending.hydration(&engine) == Hydration::Ready
                };
                if ready {
                    set_status(&mut app.engine.borrow_mut(), &pending.session, &pending.id, "", false);
                    match pending.then {
                        Then::Open => open_card(&app, &window, &pending.id, Some((&pending.session, "html_form"))),
                        Then::Browser => { open_page(&app, &pending.id, &pending.session); }
                    }
                }
                pending.release(&app, !ready);
            });
        }
        Hydration::Failed(why) => {
            AWAITING.with(|a| a.borrow_mut().take());
            pending.release(app, false);
            // i18n: Native artifact view. Load error. {} gives the reason.
            set_status(&mut app.engine.borrow_mut(), &pending.session, &pending.id, &tr!("Not loaded: {}", why), true);
        }
        Hydration::Gone | Hydration::Unknown => cancel_pending_open(app),
    }
}

pub(crate) fn unavailable(app: &App) {
    // i18n: an artifact was removed or multiple computers listed the same id
    app.engine.borrow_mut().report_error(&tr!(
        "This artifact is unavailable. Open it on the computer it came from."
    ));
    slint::Timer::single_shot(Duration::ZERO, pump);
}

/// An HTML form artifact's body for the report viewer, read as Markdown
/// straight from its HTML. The viewer keeps text and links only, so the
/// Host-resource sanitizing of report_for_artifact (capture regexes over
/// every data: picture and font) would be thrown away; on a 1.16 MB report
/// it held the window for seconds.
pub fn html_report(artifact: &Value, id: &str) -> Option<clarp_core::json::Object> {
    let content = artifact.get("content").and_then(Value::as_str)?;
    if artifact["artifact_id"] != id
        || !matches!(artifact["type"].as_str(), Some("html_form" | "html_report" | "report"))
        || content.trim().is_empty()
        || (artifact["type"] == "report" && !clarp_core::text::looks_like_html_report(content))
    {
        return None;
    }
    let mut row = clarp_core::json::Object::new();
    row.insert("artifact_id".into(), id.into());
    row.insert("title".into(), text(artifact, "title").into());
    row.insert("summary".into(), text(artifact, "summary").into());
    row.insert("type".into(), artifact["type"].clone());
    row.insert("isHtml".into(), true.into());
    row.insert("converted".into(), true.into());
    row.insert("body".into(), crate::updates_view::html_markdown(content).into());
    row.insert("rawSource".into(), content.into());
    Some(row)
}

#[cfg(test)]
mod chat_open_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn artifact_chat_dispatches_every_card_to_a_viewer() {
        for embedded in [true, false] {
            for kind in [
                "pdf", "file", "document", "research", "html_form", "podcast", "story",
                "image", "media", "audio", "video", "plan", "code_change", "data", "release",
                "native_ui", "render_spec", "future_kind",
            ] {
                let row = json!({"artifact_id":"card", "type":kind, "summary":"Overview"});
                assert!(!artifact_item(&row).action.is_empty(), "{kind}");
                let action = card_action(Cow::Borrowed(&row), embedded);
                match kind {
                    "native_ui" => assert!(matches!(action, CardAction::Native)),
                    "code_change" | "release" => assert!(matches!(action, CardAction::Report)),
                    _ => assert!(matches!(action, CardAction::Canvas(ref target) if target == &row), "{kind}"),
                }
            }
        }
    }

    #[test]
    fn explicit_html_fragments_reach_the_live_panel() {
        for kind in ["html_form", "html_report"] {
            let row = json!({"type": kind, "artifact_id":"a", "content":"<form><input type=range></form>"});
            assert_eq!(html_report(&row, "a").unwrap()["isHtml"], true);
            assert!(matches!(card_action(Cow::Borrowed(&row), true), CardAction::Report));
        }
    }

    #[test]
    fn a_countdown_offers_nothing_to_open() {
        let row = json!({"artifact_id":"card", "type":"countdown", "target_at":"2027-01-01T00:00:00Z"});
        assert!(artifact_item(&row).action.is_empty());
        assert!(matches!(card_action(Cow::Borrowed(&row), true), CardAction::Select));
    }

    #[test]
    fn only_a_folder_on_this_computer_is_opened() {
        let mut row = json!({"artifact_id":"card", "session":"rachel", "type":"directory", "root":"workspace", "relative_path":"counts"});
        assert!(matches!(card_action(Cow::Borrowed(&row), true), CardAction::Directory(_)));
        row["session"] = "shared:1".into();
        assert!(matches!(card_action(Cow::Borrowed(&row), true), CardAction::Select));
    }

    #[test]
    fn artifact_chat_routes_lazy_and_inline_bodies() {
        for kind in ["document", "research", "html_form"] {
            let mut row = json!({"type":kind, "artifact_id":"card", "content_omitted":{"reason":"summary","bytes":42}});
            let action = card_action(Cow::Borrowed(&row), true);
            if kind == "html_form" {
                assert!(matches!(action, CardAction::Hydrate));
            } else {
                assert!(matches!(action, CardAction::Report));
            }
            row["content"] = "Body".into();
            if kind == "html_form" {
                assert!(matches!(card_action(Cow::Borrowed(&row), false), CardAction::Browser));
            }
            assert!(matches!(card_action(Cow::Borrowed(&row), true), CardAction::Report));
        }
    }
}
