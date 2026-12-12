//! Opening artifacts in the panel or browser, HTML form serving, and whole-artifact hydration.

use std::time::Duration;

use clarp_core::tr;
use serde_json::Value;
use slint::ComponentHandle;

use crate::{App, AppWindow};

use super::downloads::{download, open_directory};
use super::navigation::{RETURN_TO_CHAT, toggles};
use super::*;

/// A card's action (Enter on the selected card, or a click).
pub fn open(app: &App, window: &AppWindow, id: &str) {
    cancel_pending_open(app);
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
    let action = {
        let engine = app.engine.borrow();
        engine.artifact_row(id).map(|row| {
            card_action(row, clarp_core::prefs::in_panel_webview_enabled(engine.settings()))
        })
    };
    let Some(action) = action else {
        unavailable(app);
        return;
    };
    let moved = *app.artifact_cursor.borrow() != id;
    *app.artifact_cursor.borrow_mut() = id.to_owned();
    match action {
        CardAction::Hydrate => await_whole(app, id, Then::Open),
        CardAction::Report => {
            crate::updates_view::open_report(app, window, id);
            RETURN_TO_CHAT.with(|r| r.set(true));
        }
        CardAction::Browser => {
            if let Some(url) = page_url(app, id, false) {
                eprintln!("clarp-slint: opening {id} in the browser (pid {}); window {}", std::process::id(), window_state(window));
                crate::view::open_page(&url);
                watch_window(id);
            }
        }
        CardAction::Focus => app.focus_transcript(),
        CardAction::Pdf => {
            crate::artifact_panel::open_pdf(app, window, id);
            RETURN_TO_CHAT.with(|r| r.set(true));
        }
        CardAction::Download(row, kind) => download(app, &row, kind),
        CardAction::Directory(row) => open_directory(app, &row),
        CardAction::Link(url) => crate::open_link(&url),
        CardAction::Audio => {
            media::quick(app, id, window.get_surface() == "artifacts");
            if !moved { return; }
        }
        CardAction::Select => {}
    }
    app.refresh(&[Change::Updates]);
}

/// Choose the action while borrowing the library row. Only a download
/// or a directory needs to carry the complete payload past this borrow.
enum CardAction {
    Hydrate,
    Report,
    Browser,
    Focus,
    Pdf,
    Download(Value, &'static str),
    Directory(Value),
    Link(String),
    Audio,
    Select,
}

fn card_action(row: std::borrow::Cow<'_, Value>, embedded: bool) -> CardAction {
    use CardAction::*;
    match row.get("type").and_then(Value::as_str).unwrap_or_default() {
        "html_form" if !clarp_core::artifact_summary::complete(&row) => Hydrate,
        "html_form" if opens_in_browser(&row) => if embedded { Report } else { Browser },
        "decision" | "question" => Focus,
        "video" => Download(row.into_owned(), "video"),
        "file" if embedded && crate::artifact_panel::is_pdf_artifact(&row) => Pdf,
        "file" => Download(row.into_owned(), "file"),
        "directory" => Directory(row.into_owned()),
        "workflow_run" => Link(text(&row, "run_url")),
        "audio" => Audio,
        "plan" if clarp_core::artifact_summary::plan_marker(&row).is_some() => Report,
        "plan" | "code_change" | "data" | "release" if clarp_presenter::artifacts::has_artifact_detail(&row) => Report,
        _ if row.as_object().is_some_and(clarp_core::text::artifact_is_viewable_report) => Report,
        _ => Select,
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
    let key = format!("{}\u{0}{}\u{0}{}", text(artifact, "artifact_id"), artifact.get("version").unwrap_or(&Value::Null), text(artifact, "updated_at"));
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
    page_url(app, id, true)
}

fn page_url(app: &App, id: &str, embedded: bool) -> Option<String> {
    let result = {
        let mut engine = app.engine.borrow_mut();
        let row = engine.artifact_row(id)?;
        let kind = row.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind == "html_form" && !clarp_core::artifact_summary::complete(&row) {
            return None;
        }
        let trimmed = row.get("content").and_then(Value::as_str)?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let svg = starts_with_svg(trimmed);
        if kind != "html_form" && !svg
            && !(matches!(kind, "document" | "research" | "file") && clarp_core::text::looks_like_html_report(trimmed))
        {
            return None;
        }
        let context = crate::form_server::FormContext::for_artifact(&engine, id, &row)?;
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
            let current = engine.artifact_row(id)?;
            crate::form_server::serve(id, &current, context, false, events)
        } else {
            crate::form_server::serve(id, &row, context, svg, None)
        }
    };
    match result {
        Ok(url) => Some(url),
        Err(error) => {
            eprintln!("clarp-slint: {error}");
            // i18n: artifact card status: the form or report did not open; {} is the reason
            app.engine.borrow_mut().set_artifact_problem(id, &tr!("Not opened: {}", error));
            None
        }
    }
}

/// An HTML report's whole page in a new browser window, whatever O does
/// with it: a read-only html_form, or a document or research written in
/// HTML, on the bridge-free report page. A form opens with its events and grants.
pub fn open_in_browser(app: &App, id: &str) -> bool {
    cancel_pending_open(app);
    let (kind, incomplete) = {
        let engine = app.engine.borrow();
        let Some(row) = engine.artifact_row(id) else { return false };
        let kind = text(&row, "type");
        let incomplete = kind == "html_form" && !clarp_core::artifact_summary::complete(&row);
        (kind, incomplete)
    };
    if incomplete {
        await_whole(app, id, Then::Browser);
        app.refresh(&[Change::Updates]);
        return true;
    }
    let Some(url) = page_url(app, id, false) else {
        eprintln!("clarp-slint: {id} ({kind}) has no HTML page to open");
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
    if window.get_overlay() == "report" || (panel.get_open() && panel.get_mode() == "report") {
        return crate::artifact_panel::open_panel_browser(app, window);
    }
    if let Some(id) = selected(app) {
        return open_in_browser(app, &id);
    }
    let engine = app.engine.borrow();
    let html = |id: &String| engine.artifact_row(id).is_some_and(|a| {
        let content = a.get("content").and_then(Value::as_str).unwrap_or_default();
        match text(&a, "type").as_str() {
            "html_form" => is_report(&a),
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

/// The selection stays pinned until its callback runs. A new selection,
/// dismissal or owner change revokes the pending callback, including an
/// already queued open on the same artifact id.
struct PendingOpen {
    id: String,
    then: Then,
    context: crate::form_server::FormContext,
    marker: Option<clarp_core::artifact_summary::ContentMarker>,
    scheduled: std::cell::Cell<bool>,
}

impl PendingOpen {
    fn current(&self, engine: &clarp_engine::Engine) -> bool {
        let Some(row) = engine.artifact_row(&self.id) else { return false; };
        if crate::form_server::FormContext::for_artifact(engine, &self.id, &row).as_ref() != Some(&self.context) {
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
        if clear && engine.form_owner(&self.id).is_some_and(|owner| {
            owner.form_event_origin() == self.context.owner && owner.media_pairing_for("") == self.context.pairing
        }) {
            engine.set_artifact_status(&self.id, "");
        }
    }
}

thread_local! {
    static AWAITING: std::cell::RefCell<Option<std::rc::Rc<PendingOpen>>> = const { std::cell::RefCell::new(None) };
}

pub fn cancel_pending_open(app: &App) {
    if let Some(previous) = AWAITING.with(|slot| slot.borrow_mut().take()) {
        previous.release(app, true);
    }
}

fn await_whole(app: &App, id: &str, then: Then) {
    let pending = {
        let engine = app.engine.borrow();
        let Some(row) = engine.artifact_row(id) else { return; };
        let Some(context) = crate::form_server::FormContext::for_artifact(&engine, id, &row) else { return; };
        PendingOpen {
            id: id.to_owned(),
            then,
            context,
            marker: clarp_core::artifact_summary::content_marker(&row),
            scheduled: std::cell::Cell::new(false),
        }
    };
    cancel_pending_open(app);
    AWAITING.with(|a| *a.borrow_mut() = Some(std::rc::Rc::new(pending)));
    let state = app.engine.borrow_mut().need_artifact(id);
    if matches!(state, clarp_engine::Hydration::Loading | clarp_engine::Hydration::Omitted) {
        if then == Then::Open {
            crate::panel_webview::prepare_when(|app, _| {
                let engine = app.engine.borrow();
                AWAITING.with_borrow(|slot| slot.as_ref().is_some_and(|pending| {
                    pending.then == Then::Open
                        && pending.current(&engine)
                        && engine.artifact_row(&pending.id).is_some_and(|row| row["type"] == "html_form")
                }))
            });
        }
        // i18n: artifacts gallery footer while it loads
        app.engine.borrow_mut().set_artifact_status(id, &tr!("Loading…"));
    }
}

pub fn settle_hydration(app: &App) {
    use clarp_engine::Hydration;
    let Some(pending) = AWAITING.with(|a| a.borrow().clone()) else { return; };
    if !pending.current(&app.engine.borrow()) {
        cancel_pending_open(app);
        return;
    }
    if pending.scheduled.get() { return; }
    let state = app.engine.borrow().artifact_hydration(&pending.id);
    match state {
        Hydration::Loading | Hydration::Omitted => {}
        Hydration::Ready => {
            pending.scheduled.set(true);
            slint::Timer::single_shot(Duration::ZERO, move || {
                let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return; };
                if !AWAITING.with(|slot| slot.borrow().as_ref().is_some_and(|next| std::rc::Rc::ptr_eq(next, &pending))) {
                    return;
                }
                AWAITING.with(|a| a.borrow_mut().take());
                let ready = {
                    let engine = app.engine.borrow();
                    pending.current(&engine) && matches!(engine.artifact_hydration(&pending.id), Hydration::Ready)
                };
                if ready {
                    app.engine.borrow_mut().set_artifact_status(&pending.id, "");
                    match pending.then {
                        Then::Open => open(&app, &window, &pending.id),
                        Then::Browser => { open_in_browser(&app, &pending.id); }
                    }
                }
                pending.release(&app, !ready);
            });
        }
        Hydration::Failed(why) => {
            AWAITING.with(|a| a.borrow_mut().take());
            pending.release(app, false);
            // i18n: artifact card status: its full content did not load; {} is why
            app.engine.borrow_mut().set_artifact_problem(&pending.id, &tr!("Not loaded: {}", why));
        }
        Hydration::Gone | Hydration::Unknown => cancel_pending_open(app),
    }
}


pub(crate) fn unavailable(app: &App) {
    // i18n: an artifact was removed or multiple Hosts listed the same id
    app.engine.borrow_mut().report_error(&tr!("This artifact is unavailable. Open it on its original Host."));
    slint::Timer::single_shot(Duration::ZERO, pump);
}

/// An HTML form artifact's body for the report viewer, read as Markdown
/// straight from its HTML. The viewer keeps text and links only, so the
/// Host-resource sanitizing of report_for_artifact (capture regexes over
/// every data: picture and font) would be thrown away; on a 1.16 MB report
/// it held the window for seconds.
pub fn html_report(app: &App, id: &str) -> Option<clarp_core::json::Object> {
    let engine = app.engine.borrow();
    let artifact = engine.artifact_row(id)?;
    let content = artifact.get("content").and_then(Value::as_str)?;
    if artifact.get("type").and_then(Value::as_str) != Some("html_form")
        || content.trim().is_empty() || !clarp_core::text::looks_like_html_report(content)
    {
        return None;
    }
    let mut row = clarp_core::json::Object::new();
    row.insert("artifact_id".into(), id.into());
    row.insert("title".into(), text(&artifact, "title").into());
    row.insert("summary".into(), text(&artifact, "summary").into());
    row.insert("type".into(), "html_form".into());
    row.insert("isHtml".into(), true.into());
    row.insert("converted".into(), true.into());
    row.insert("body".into(), crate::updates_view::html_markdown(content).into());
    row.insert("rawSource".into(), content.into());
    Some(row)
}
