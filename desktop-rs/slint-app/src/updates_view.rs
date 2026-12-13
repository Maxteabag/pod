//! The Updates surface and report viewer: thin Slint bridge bindings over
//! [`clarp_presenter::updates`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::json;
use clarp_engine::Change;
use clarp_presenter::updates::{
    self as presenter, ReportCacheKey, ReportFingerprint, extract_markdown_links, report_cache_key,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc};

pub use clarp_presenter::updates::html_markdown;

use crate::{
    App, AppWindow, ArtifactView, AttentionView, JobView, MessageBlock, StoryBubble,
    UpdatesBridge, commands, pump_now,
};
use crate::artifacts_library_view::{ArtifactList, DeleteTarget};
use clarp_core::tr;

// i18n-screen: updates

const REPORT_CACHE_CAP: usize = 16;

type CachedReportBody = (Vec<MessageBlock>, Vec<String>);

#[derive(Clone, PartialEq, Eq)]
struct ReportTarget {
    id: String,
    session: String,
    scope: String,
}

thread_local! {
    static REPORT: RefCell<Option<ReportTarget>> = const { RefCell::new(None) };
    static POLL: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static ARMED_DELETE: RefCell<Option<DeleteTarget>> = const { RefCell::new(None) };
    static LAST_REPORT: RefCell<Option<ReportFingerprint>> = const { RefCell::new(None) };
    static REPORT_BLOCKS_CACHE: RefCell<crate::model_sync::LruCache<ReportCacheKey, CachedReportBody>> =
        RefCell::new(crate::model_sync::LruCache::new(REPORT_CACHE_CAP));
    static REPORT_LINKS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Drops cached parsed report blocks when no report is open and the window is hidden or occluded.
pub(crate) fn trim_caches() {
    if REPORT.with_borrow(Option::is_none) {
        REPORT_BLOCKS_CACHE.with(|cache| cache.borrow_mut().clear());
    }
}

fn text(object: &json::Object, key: &str) -> String {
    json::js_string(object.get(key))
}

/// Wires `UpdatesBridge` callbacks to the engine and surface actions.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<UpdatesBridge>();
    bridge.on_refresh(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().load_updates();
            pump_now(&app);
        }
    });
    bridge.on_resolve_decision(|id, choice, revision| {
        if let Some(app) = crate::app() {
            app.engine
                .borrow_mut()
                .resolve_decision(&id, &choice, i64::from(revision));
            pump_now(&app);
        }
    });
    bridge.on_cancel_job(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_job(&app, &window, &id, true);
        }
    });
    bridge.on_job_output(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_job(&app, &window, &id, false);
        }
    });
    bridge.on_open_report(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_update(&app, &window, &id, &session);
        }
    });
    bridge.on_open_chat(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_chat(&app, &window, &session);
        }
    });
    bridge.on_delete_artifact(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            delete_artifact(&app, &window, &id, &session);
        }
    });
    bridge.on_cancel_delete_artifact(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            cancel_delete_artifact(&app, &window);
        }
    });
}

pub fn clear_if_hidden(window: &AppWindow) {
    if window.get_surface() == "updates" {
        return;
    }
    ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
    let bridge = window.global::<UpdatesBridge>();
    bridge.set_selected_artifact(-1);
    crate::model_sync::clear_model_rc(&bridge.get_stories(), |m| bridge.set_stories(m));
    crate::model_sync::clear_model_rc(&bridge.get_attention(), |m| bridge.set_attention(m));
    crate::model_sync::clear_model_rc(&bridge.get_jobs(), |m| bridge.set_jobs(m));
    crate::model_sync::clear_model_rc(&bridge.get_artifacts(), |m| bridge.set_artifacts(m));
}

pub fn show(app: &App, window: &AppWindow) {
    let attention_count = app.engine.borrow().attention_count() as i32;
    if window.get_attention() != attention_count {
        window.set_attention(attention_count);
    }
    if window.get_surface() != "updates" {
        clear_if_hidden(window);
        return;
    }
    let vm = ARMED_DELETE.with_borrow_mut(|armed| {
        let engine = app.engine.borrow();
        presenter::project_updates_surface(&*engine, DeleteTarget::armed_row(armed, &engine))
    });
    let stories: Vec<StoryBubble> = vm
        .stories
        .into_iter()
        .map(|s| StoryBubble {
            portrait: crate::avatar_view::portrait(app, &s.session, 42.0),
            initial: s.initial.into(),
            session: s.session.into(),
            name: s.name.into(),
            unseen: s.unseen,
            count: s.count,
        })
        .collect();
    let attention: Vec<AttentionView> = vm
        .attention
        .into_iter()
        .map(|a| AttentionView {
            pending: a.pending,
            title: a.title.into(),
            question: a.question.into(),
            context: a.context.into(),
            meta: a.meta.into(),
            no_label: a.no_label.into(),
            yes_label: a.yes_label.into(),
            revision: a.revision,
            id: a.id.into(),
        })
        .collect();
    let jobs: Vec<JobView> = vm
        .jobs
        .into_iter()
        .map(|j| JobView {
            pending: j.pending,
            title: j.title.into(),
            detail: j.detail.into(),
            active: j.active,
            failed: j.failed,
            status: j.status.into(),
            progress: j.progress,
            can_cancel: j.can_cancel,
            id: j.id.into(),
        })
        .collect();
    let artifacts: Vec<ArtifactView> = vm
        .artifacts
        .into_iter()
        .map(|a| ArtifactView {
            id: a.id.into(),
            kind: a.kind.into(),
            failed: a.failed,
            outcome: a.outcome.into(),
            title: a.title.into(),
            summary: a.summary.into(),
            progress: a.progress.into(),
            countdown: a.countdown.into(),
            readable: a.readable,
            session: a.session.into(),
            form: a.form,
            can_delete: a.can_delete,
            confirm_delete: a.confirm_delete,
            deleting: a.deleting,
        })
        .collect();
    let bridge = window.global::<UpdatesBridge>();
    crate::model_sync::sync_model_rc(&bridge.get_stories(), stories, |m| bridge.set_stories(m));
    crate::model_sync::sync_model_rc(&bridge.get_attention(), attention, |m| {
        bridge.set_attention(m)
    });
    crate::model_sync::sync_model_rc(&bridge.get_jobs(), jobs, |m| bridge.set_jobs(m));
    // Live updates can reorder one Host's rows while a key is being pressed.
    let selected = bridge.get_selected_artifact();
    let index = usize::try_from(selected).ok()
        .and_then(|i| bridge.get_artifacts().row_data(i))
        .and_then(|row| artifacts.iter().position(|a| a.id == row.id && a.session == row.session))
        .map_or(-1, |i| i as i32);
    crate::model_sync::sync_model_rc(&bridge.get_artifacts(), artifacts, |m| {
        bridge.set_artifacts(m)
    });
    if index != selected {
        bridge.set_selected_artifact(index);
    }
    if bridge.get_loading() != vm.loading {
        bridge.set_loading(vm.loading);
    }
    if bridge.get_error() != vm.error.as_str() {
        bridge.set_error(vm.error.into());
    }
}

pub fn open(app: &App, window: &AppWindow) {
    window.set_surface("updates".into());
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    app.engine.borrow_mut().load_updates();
    show(app, window);
    crate::motion::sync(app, window);
    window.invoke_focus_updates();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(10), || {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        if window.get_surface() != "updates" {
            POLL.with(|p| p.borrow_mut().take());
            return;
        }
        app.engine.borrow_mut().poll_updates();
        pump_now(&app);
    });
    POLL.with(|p| *p.borrow_mut() = Some(timer));
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes.contains(&Change::Updates) {
        show(app, window);
        crate::artifacts_view::settle_hydration(app);
        crate::artifact_panel::settle_inline_fetches(app, window);
        if *app.overlay.borrow() == "report" && REPORT.with_borrow(Option::is_some) {
            show_report(app, window);
        }
        commands::show_hints(app, window);
    }
    let processes = changes.iter().any(|c| {
        matches!(
            c,
            Change::Processes | Change::Roster | Change::Updates | Change::Stopped(_)
        )
    });
    if processes {
        crate::processes_view::show(app, window);
    }
}

pub fn open_chat(app: &Rc<App>, window: &AppWindow, session: &str) {
    ARMED_DELETE.with(|a| *a.borrow_mut() = None);
    if session.is_empty() {
        return;
    }
    app.engine.borrow_mut().select(session);
    window.set_surface("chats".into());
    clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::teams_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
    pump_now(app);
    app.focus_composer();
    commands::show_hints(app, window);
    crate::motion::sync(app, window);
}

fn delete_artifact(app: &Rc<App>, window: &AppWindow, artifact_id: &str, session: &str) {
    ARMED_DELETE.with_borrow_mut(|armed| {
        DeleteTarget::press(armed, &mut app.engine.borrow_mut(), ArtifactList::Updates, artifact_id, session);
    });
    show(app, window);
    pump_now(app);
}

pub fn cancel_delete_artifact(app: &App, window: &AppWindow) {
    ARMED_DELETE.with(|a| *a.borrow_mut() = None);
    show(app, window);
}

pub fn next_attention(app: &Rc<App>, window: &AppWindow) {
    let session = crate::triage::attention_queue(&app.engine.borrow())
        .into_iter()
        .next()
        .unwrap_or_default();
    if !session.is_empty() {
        open_chat(app, window, &session);
    }
}

// ---- the report viewer ------------------------------------------------------

fn open_update(app: &App, window: &AppWindow, id: &str, session: &str) {
    let native = {
        let engine = app.engine.borrow();
        let Some(row) = engine.library_artifact(id, session) else { return };
        (row["type"] == "native_ui").then(|| row.clone())
    };
    if let Some(row) = native {
        crate::artifact_panel::open_artifact_row(app, window, id, row);
    } else {
        open_report(app, window, id, session);
    }
}

pub fn open_report(app: &App, window: &AppWindow, artifact_id: &str, session: &str) {
    let Some(scope) = app.engine.borrow().artifact_host_scope(session) else { return };
    let target = ReportTarget { id: artifact_id.to_owned(), session: session.to_owned(), scope };
    REPORT.with_borrow_mut(|r| {
        if r.as_ref() != Some(&target) {
            // Another Host can have an identical title, body and ID. It
            // still needs its own revision history and list navigation.
            LAST_REPORT.with_borrow_mut(|last| *last = None);
        }
        *r = Some(target);
    });
    commands::open_overlay(app, window, "report");
    app.engine
        .borrow_mut()
        .set_report_in_view(Some(artifact_id), Some(session));
    let started = std::time::Instant::now();
    show_report(app, window);
    eprintln!(
        "clarp-slint: report {artifact_id} shown in {} ms ({} blocks)",
        started.elapsed().as_millis(),
        slint::Model::row_count(&window.global::<crate::ReportBridge>().get_blocks())
    );
    window.invoke_focus_report();
}

pub fn current_report() -> String {
    REPORT.with_borrow(|r| r.as_ref().map(|v| v.id.clone()).unwrap_or_default())
}

pub(crate) fn current_report_session(id: &str) -> Option<String> {
    REPORT.with_borrow(|r| r.as_ref().filter(|t| t.id == id).map(|t| t.session.clone()))
}

/// Keep the panel metadata, body and external reader on the same connection.
pub(crate) fn current_report_row(app: &App, id: &str) -> Option<Value> {
    REPORT.with_borrow(|r| {
        let target = r.as_ref().filter(|t| t.id == id)?;
        let engine = app.engine.borrow();
        if engine.artifact_host_scope(&target.session)? != target.scope {
            return None;
        }
        let mut row = engine.selected_report_row(&target.session, id)?.0.clone();
        row["session"] = Value::from(target.session.as_str());
        Some(row)
    })
}

pub fn clear_current_report() {
    REPORT.with_borrow_mut(|r| *r = None);
    LAST_REPORT.with(|r| *r.borrow_mut() = None);
}

pub fn open_report_link(index: i32) {
    let url = REPORT_LINKS
        .with(|l| usize::try_from(index).ok().and_then(|i| l.borrow().get(i).cloned()));
    if let Some(url) = url {
        crate::open_link(&url);
    }
}

fn show_report(app: &App, window: &AppWindow) {
    let Some(target) = REPORT.with_borrow(Clone::clone) else { return };
    let id = target.id;
    let selected = {
        let engine = app.engine.borrow();
        engine.artifact_host_scope(&target.session)
            .filter(|scope| scope == &target.scope)
            .and_then(|_| engine.selected_report_row(&target.session, &id))
            .map(|(row, hydration, origin)| (row.clone(), hydration, origin.to_owned()))
    };
    let Some((row, hydration, origin)) = selected else {
        commands::close_overlay(app, window);
        return;
    };
    if !report_body_in(app, window, &id, &row, &hydration) {
        return;
    }
    let report = crate::artifacts_view::html_report(&row, &id)
        .or_else(|| crate::artifacts_view::report_detail(&row, &id, hydration, &origin))
        .unwrap_or_default();
    let html_flag = json::boolean(&report, "isHtml");
    let body = text(&report, "body");
    let raw_source = {
        let raw = text(&report, "rawSource");
        if raw.is_empty() { body.clone() } else { raw }
    };
    let is_svg = {
        let t = raw_source.trim_start();
        t.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("<svg"))
    };
    let html = html_flag || is_svg;
    let title = text(&report, "title");
    let summary = text(&report, "summary");
    let kind = text(&report, "kind");
    let fingerprint = ReportFingerprint {
        id: id.clone(),
        title: title.clone(),
        summary: summary.clone(),
        kind: kind.clone(),
        html,
        raw_source: raw_source.clone(),
        body: body.clone(),
    };
    let panel_open = window.global::<crate::ArtifactPanelBridge>().get_open();
    if panel_open && LAST_REPORT.with(|r| r.borrow().as_ref() == Some(&fingerprint)) {
        return;
    }
    let convert_html = html_flag && !json::boolean(&report, "converted");
    let cache_key = report_cache_key(&id, convert_html, &body);
    let (blocks, found) = REPORT_BLOCKS_CACHE
        .with(|cache| cache.borrow_mut().get_cloned(&cache_key))
        .unwrap_or_else(|| {
            let markdown = if convert_html {
                html_markdown(&body)
            } else {
                body
            };
            let blocks: Vec<MessageBlock> = crate::view::coalesce_plain_prose(
                clarp_engine::blocks::blocks(&markdown)
                    .iter()
                    .map(|b| crate::view::message_block(b, false))
                    .collect(),
            );
            let found = extract_markdown_links(&markdown);
            REPORT_BLOCKS_CACHE.with(|cache| {
                cache
                    .borrow_mut()
                    .insert(cache_key, (blocks.clone(), found.clone()));
            });
            (blocks, found)
        });
    let link_count = found.len() as i32;
    let report = window.global::<crate::ReportBridge>();
    crate::model_sync::sync_model_rc(&report.get_blocks(), blocks, |m| report.set_blocks(m));
    let blocks_model = report.get_blocks();
    if report.get_links() != link_count {
        report.set_links(link_count);
    }
    REPORT_LINKS.with(|l| *l.borrow_mut() = found);
    if report.get_title() != title.as_str() {
        report.set_title(title.clone().into());
    }
    if report.get_summary() != summary.as_str() {
        report.set_summary(summary.clone().into());
    }
    if report.get_html() != html {
        report.set_html(html);
    }
    if report.get_browser() != html {
        report.set_browser(html);
    }
    if report.get_kind() != kind.as_str() {
        report.set_kind(kind.clone().into());
    }
    LAST_REPORT.with(|r| *r.borrow_mut() = Some(fingerprint));
    crate::artifact_panel::show_report(
        app,
        window,
        &id,
        &title,
        &summary,
        &kind,
        html,
        html,
        link_count,
        blocks_model,
        &raw_source,
    );
}

fn report_body_in(app: &App, window: &AppWindow, id: &str, row: &Value, state: &clarp_engine::Hydration) -> bool {
    use clarp_engine::Hydration;
    if *state == Hydration::Gone {
        commands::close_overlay(app, window);
        return false;
    }
    let missing_form = row.get("type").and_then(Value::as_str) == Some("html_form")
        && row.get("content").is_none()
        && row.get("content_omitted").is_some();
    let missing_plan = clarp_core::artifact_summary::plan_marker(row).is_some()
        && clarp_core::artifact_summary::plan_object(row).is_none();
    if !missing_form && !missing_plan {
        return true;
    }
    let said = match state {
        // i18n: artifact card status: its full content did not load; {} is why
        Hydration::Failed(why) => tr!("Not loaded: {}", why),
        // i18n: artifacts gallery footer while it loads
        _ => tr!("Loading…"),
    };
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = if missing_plan { "PLAN" } else { "REPORT" };
    LAST_REPORT.with(|r| *r.borrow_mut() = None);
    let report = window.global::<crate::ReportBridge>();
    crate::model_sync::clear_model_rc(&report.get_blocks(), |m| report.set_blocks(m));
    let empty_blocks = ModelRc::default();
    report.set_title(title.into());
    report.set_summary(said.clone().into());
    report.set_html(false);
    report.set_browser(false);
    report.set_links(0);
    REPORT_LINKS.with(|l| l.borrow_mut().clear());
    crate::artifact_panel::show_report(
        app,
        window,
        id,
        title,
        &said,
        kind,
        false,
        false,
        0,
        empty_blocks,
        "",
    );
    false
}
