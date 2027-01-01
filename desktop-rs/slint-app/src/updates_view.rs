//! The Updates surface and report viewer: thin Slint bridge bindings over
//! [`clarp_presenter::updates`].

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::Session;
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

use crate::form_server::FormContext;

#[derive(PartialEq)]
struct MountedReport {
    displayed: ReportFingerprint,
    form: Option<FormContext>,
    converted: bool,
}

/// Compare the borrowed raw page before converting or allocating its text.
/// A header-only grant or version change still refreshes the mounted page.
fn form_context(engine: &clarp_engine::Engine, id: &str, session: &str, mounted: bool) -> Option<(FormContext, bool)> {
    // Read-only reports can share an ID across Hosts. page_context still
    // requires a unique submit and journal owner for an interactive form.
    let row = crate::artifacts_view::scoped_row(engine, id, session)?;
    if row["type"] != "html_form" || row["session"].as_str().unwrap_or_default() != session {
        return None;
    }
    let context = crate::artifacts_view::page_context(engine, id, &row)?;
    let unchanged = mounted && LAST_REPORT.with(|last| {
        let last = last.borrow();
        let Some(last) = last.as_ref() else { return false };
        let saved = &last.displayed;
        last.converted && last.form.as_ref() == Some(&context) && saved.id == id
            && row.get("title").and_then(Value::as_str) == Some(saved.title.as_str())
            && row.get("summary").and_then(Value::as_str) == Some(saved.summary.as_str())
            && row.get("content").and_then(Value::as_str) == Some(saved.raw_source.as_str())
    });
    Some((context, unchanged))
}

#[derive(Clone, PartialEq, Eq)]
struct ReportTarget {
    id: String,
    session: String,
    scope: String,
    pairing: Option<clarp_engine::MediaPairing>,
}

thread_local! {
    static REPORT: RefCell<Option<ReportTarget>> = const { RefCell::new(None) };
    static POLL: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static ARMED_DELETE: RefCell<Option<DeleteTarget>> = const { RefCell::new(None) };
    static LAST_REPORT: RefCell<Option<Rc<MountedReport>>> = const { RefCell::new(None) };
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
    bridge.bind_answer_card(|session, id, revision, kind, answer| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().answer_attention(&session, &id, i64::from(revision), &kind, &answer);
            pump_now(&app);
        }
    });
    bridge.bind_open_recording(|session, decision| {
        let Some(app) = crate::app() else { return };
        let Some((id, title)) = app.engine.borrow().decision_recording(&session, &decision) else { return };
        crate::playback::open(&app, crate::playback::Request {
            key: format!("recording:{session}:{id}"),
            session: session.to_string(),
            kind: crate::playback::Kind::Audio,
            path: format!("/recordings/{id}/audio"),
            title,
            filename: format!("{id}.m4a"),
            poster: None,
            duration_ms: 0,
            autoplay: false,
        });
    });
    bridge.bind_refresh(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().load_updates();
            pump_now(&app);
        }
    });
    bridge.bind_resolve_decision(|id, choice, revision| {
        if let Some(app) = crate::app() {
            if choice == "dismiss" {
                app.engine.borrow_mut().dismiss_attention(&id, i64::from(revision));
            } else {
                app.engine.borrow_mut().resolve_decision(&id, &choice, i64::from(revision));
            }
            pump_now(&app);
        }
    });
    bridge.bind_snooze_decision(|session, artifact, id, revision, seconds| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().set_decision_snooze(
                &session, &artifact, &id, i64::from(revision), u32::try_from(seconds).ok().filter(|&secs| secs > 0),
            );
            pump_now(&app);
        }
    });
    bridge.bind_cancel_job(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_job(&app, &window, &id, true);
        }
    });
    bridge.bind_job_output(|id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::processes_view::open_job(&app, &window, &id, false);
        }
    });
    bridge.bind_open_report(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_update(&app, &window, &id, &session);
        }
    });
    bridge.bind_open_chat(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_chat(&app, &window, &session);
        }
    });
    bridge.bind_delete_artifact(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            delete_artifact(&app, &window, &id, &session);
        }
    });
    bridge.bind_cancel_delete_artifact(|| {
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
    bridge.set_active_jobs(0);
    crate::model_sync::clear_model_rc(&bridge.get_stories(), |m| bridge.set_stories(m));
    crate::model_sync::clear_model_rc(&bridge.get_attention(), |m| bridge.set_attention(m));
    crate::model_sync::clear_model_rc(&bridge.get_snoozed(), |m| bridge.set_snoozed(m));
    crate::model_sync::clear_model_rc(&bridge.get_jobs(), |m| bridge.set_jobs(m));
    crate::model_sync::clear_model_rc(&bridge.get_artifacts(), |m| bridge.set_artifacts(m));
}

pub(crate) fn attention_view(engine: &clarp_engine::Engine, a: presenter::AttentionVm, janitor: bool, portrait: slint::Image) -> AttentionView {
    let recording = engine.decision_recording(&a.session, &a.id).map(|(_, title)| title).unwrap_or_default();
    let options = a.options.into_iter().map(|(id, label, detail, recommended)| crate::ArtifactOption {
        id: id.into(), label: label.into(), detail: detail.into(), recommended,
    }).collect::<Vec<_>>();
    AttentionView {
        janitor,
        portrait,
        initial: crate::view::initial(&a.meta),
        recording: recording.into(),
        approval: a.approval,
        allow_custom: a.allow_custom,
        options: ModelRc::new(slint::VecModel::from(options)),
        pending: a.pending,
        title: a.title.into(),
        question: a.question.into(),
        context: a.context.into(),
        meta: a.meta.into(),
        no_label: a.no_label.into(),
        yes_label: a.yes_label.into(),
        revision: a.revision,
        id: a.id.into(),
        artifact_id: a.artifact_id.into(),
        session: a.session.into(),
        can_snooze: a.can_snooze,
    }
}

pub fn show(app: &App, window: &AppWindow) {
    let attention_count = app.engine.borrow().attention_count() as i32;
    let jobs = app.engine.borrow().background_jobs().iter().filter(|j| {
        clarp_presenter::processes::is_active_job(j["status"].as_str().unwrap_or_default())
    }).count();
    window.global::<crate::NavBridge>().set_active_jobs(jobs as i32);
    if window.get_attention() != attention_count {
        window.set_attention(attention_count);
    }
    if window.get_surface() != "updates" {
        clear_if_hidden(window);
        return;
    }
    let mut vm = ARMED_DELETE.with_borrow_mut(|armed| {
        let engine = app.engine.borrow();
        presenter::project_updates_surface(&*engine, DeleteTarget::armed_row(armed, &engine))
    });
    let filter = window.global::<crate::NavBridge>().get_update_filter();
    if !filter.is_empty() {
        vm.stories.clear();
        vm.artifacts.clear();
        if filter == "jobs" {
            vm.attention.clear();
            vm.snoozed.clear();
        } else {
            vm.jobs.clear();
        }
    }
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
    let attention_row = |a: presenter::AttentionVm| {
        let janitor = app.engine.borrow().roster().find(&a.session).is_some_and(|row| row.janitor);
        let portrait = if janitor { crate::avatar_view::portrait(app, &a.session, 32.0) } else { Default::default() };
        attention_view(&app.engine.borrow(), a, janitor, portrait)
    };
    let attention: Vec<_> = vm.attention.into_iter().map(attention_row).collect();
    let snoozed: Vec<_> = vm.snoozed.into_iter().map(attention_row).collect();
    let jobs: Vec<JobView> = vm
        .jobs
        .into_iter()
        .map(|j| JobView {
            pending: j.pending,
            title: j.title.into(),
            detail: j.detail.into(),
            active: j.active,
            failed: j.failed,
            cancelled: j.cancelled,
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
            raw_kind: a.raw_kind.into(),
            agent: a.agent.into(),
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
    crate::model_sync::sync_model_rc(&bridge.get_snoozed(), snoozed, |m| bridge.set_snoozed(m));
    bridge.set_delete_stays(ARMED_DELETE.with_borrow(DeleteTarget::stays));
    let active_jobs = jobs.iter().filter(|job| job.active).count() as i32;
    if bridge.get_active_jobs() != active_jobs {
        bridge.set_active_jobs(active_jobs);
    }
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
    open_filtered(app, window, "");
}

pub fn open_filtered(app: &App, window: &AppWindow, filter: &str) {
    window.global::<crate::NavBridge>().set_update_filter(filter.into());
    window.set_surface("updates".into());
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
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

/// Nothing changes under the hands of somebody who writes in it.
pub(crate) fn refresh_mounted_report(app: &App, window: &AppWindow) {
    let id = current_report();
    let writes = window.global::<crate::ArtifactPanelBridge>().get_editing();
    if *app.overlay.borrow() == "report" && !writes && crate::artifact_panel::can_refresh_report(window, &id) {
        if crate::artifact_panel::report_owner_current(app, &id) {
            show_report(app, window);
        } else {
            // Never mount another Host's row under the previous selection.
            commands::close_overlay(app, window);
        }
    }
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes.contains(&Change::Updates) {
        show(app, window);
        crate::artifacts_view::settle_hydration(app);
        crate::artifact_panel::settle_inline_fetches(app, window);
        refresh_mounted_report(app, window);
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
    ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
    if session.is_empty() {
        return;
    }
    app.engine.borrow_mut().select(&Session::new(session));
    window.set_surface("chats".into());
    clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
    crate::app::events::pump_opened(app, session);
    app.focus_composer();
    commands::show_hints(app, window);
    crate::motion::sync(app, window);
}

fn delete_artifact(app: &Rc<App>, window: &AppWindow, artifact_id: &str, session: &str) {
    ARMED_DELETE.with_borrow_mut(|armed| {
        DeleteTarget::press(armed, &mut app.engine.borrow_mut(), ArtifactList::Updates, artifact_id, session);
    });
    show(app, window);
    if ARMED_DELETE.with_borrow(Option::is_none) {
        pump_now(app);
    }
}

pub fn cancel_delete_artifact(app: &App, window: &AppWindow) {
    ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
    show(app, window);
}

pub fn next_attention(app: &Rc<App>, window: &AppWindow) {
    let session = crate::triage::attention_queue(&app.engine.borrow())
        .into_iter()
        .next()
        .unwrap_or_default();
    if !session.is_empty() {
        open_chat(app, window, &session);
    } else if let Some(teammate) = crate::people_view::list::next_unread(app) {
        crate::people_view::open(app, window, &teammate);
        app.focus_composer();
        commands::show_hints(app, window);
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
    crate::artifacts_view::cancel_pending_open(app);
    let target = {
        let engine = app.engine.borrow();
        let Some(scope) = engine.artifact_host_scope(session) else { return };
        ReportTarget {
            id: artifact_id.to_owned(),
            session: session.to_owned(),
            scope,
            pairing: engine.media_pairing_for(session),
        }
    };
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
    if *app.overlay.borrow() == "report" {
        crate::artifact_panel::take_its_pane(app, window);
    }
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
        if engine.artifact_host_scope(&target.session)? != target.scope
            || engine.media_pairing_for(&target.session) != target.pairing
        {
            return None;
        }
        let mut row = engine.selected_report_row(&target.session, id)?.0.clone();
        row["session"] = Value::from(target.session.as_str());
        Some(row)
    })
}

pub fn clear_current_report() {
    REPORT_LINKS.with(|links| links.borrow_mut().clear());
    REPORT.with_borrow_mut(|r| *r = None);
    LAST_REPORT.with(|r| *r.borrow_mut() = None);
}

pub fn open_report_link(index: i32) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if !crate::artifact_panel::report_is_current(&app, &window, &current_report()) { return; }
    let url = REPORT_LINKS
        .with(|l| usize::try_from(index).ok().and_then(|i| l.borrow().get(i).cloned()));
    if let Some(url) = url {
        crate::open_link(&url);
    }
}

fn show_report(app: &App, window: &AppWindow) {
    let Some(target) = REPORT.with_borrow(Clone::clone) else { return };
    let id = target.id;
    let mounted = crate::artifact_panel::report_is_current(app, window, &id);
    let (mut report, form, filed) = {
        let engine = app.engine.borrow();
        let selected = engine.artifact_host_scope(&target.session)
            .filter(|scope| scope == &target.scope && engine.media_pairing_for(&target.session) == target.pairing)
            .and_then(|_| engine.selected_report_row(&target.session, &id));
        let Some((row, hydration, origin)) = selected else {
            drop(engine);
            commands::close_overlay(app, window);
            return;
        };
        if hydration == clarp_engine::Hydration::Gone {
            drop(engine);
            commands::close_overlay(app, window);
            return;
        }
        let missing_form = row["type"] == "html_form"
            && row.get("content").is_none() && row.get("content_omitted").is_some();
        let missing_plan = clarp_core::artifact_summary::plan_marker(row).is_some()
            && clarp_core::artifact_summary::plan_object(row).is_none();
        if missing_form || missing_plan {
            let title = row["title"].as_str().unwrap_or_default().to_owned();
            drop(engine);
            show_pending_report(app, window, &id, &title, missing_plan, &hydration);
            return;
        }
        let form = if row["type"] == "html_form" {
            match form_context(&engine, &id, &target.session, mounted) {
                Some((_, true)) => return,
                Some((context, false)) => Some(context),
                None => {
                    drop(engine);
                    commands::close_overlay(app, window);
                    crate::artifacts_view::unavailable(app);
                    return;
                }
            }
        } else {
            None
        };
        let report = crate::artifacts_view::html_report(row, &id)
            .or_else(|| crate::artifacts_view::report_detail(row, &id, hydration, origin))
            .unwrap_or_default();
        (report, form, row["beside"]["link"].is_string())
    };
    let html_flag = json::boolean(&report, "isHtml");
    let (body, raw_source) = texts(&mut report);
    let is_svg = {
        let t = raw_source.trim_start();
        t.as_bytes().get(..4).is_some_and(|head| head.eq_ignore_ascii_case(b"<svg"))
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
        raw_source,
        body,
    };
    let converted = json::boolean(&report, "converted");
    let rendered = MountedReport { displayed: fingerprint, form, converted };
    if mounted && LAST_REPORT.with(|r| r.borrow().as_deref() == Some(&rendered)) {
        return;
    }
    let fingerprint = &rendered.displayed;
    let convert_html = html_flag && !converted;
    let cache_key = report_cache_key(&id, convert_html, &fingerprint.body);
    // Pictures in what an organization shares come from there, one by one.
    let keeper = app.engine.borrow().shared_keeper(&id).and_then(|keeper| keeper.org().cloned());
    let cached = REPORT_BLOCKS_CACHE.with(|cache| cache.borrow_mut().get_cloned(&cache_key)).filter(|_| keeper.is_none());
    let (blocks, found) = cached.unwrap_or_else(|| {
            let converted;
            let markdown = if convert_html {
                converted = html_markdown(&fingerprint.body);
                &converted
            } else {
                &fingerprint.body
            };
            let blocks = crate::artifact_panel::text_blocks(markdown, false, keeper.as_ref());
            let found = extract_markdown_links(markdown);
            if keeper.is_none() {
                REPORT_BLOCKS_CACHE.with(|cache| {
                    cache
                        .borrow_mut()
                        .insert(cache_key, (blocks.clone(), found.clone()));
                });
            }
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
    let mounted = Rc::new(rendered);
    LAST_REPORT.with(|r| *r.borrow_mut() = Some(Rc::clone(&mounted)));
    crate::artifact_panel::show_sourced_report(
        app,
        window,
        crate::artifact_panel::ReportSource::Host(&id),
        &title,
        &summary,
        &kind,
        html,
        html,
        link_count,
        blocks_model,
        &mounted.displayed.raw_source,
    );
    let displayed = &mounted.displayed;
    if !html && !filed && displayed.body != displayed.raw_source {
        // What is copied names its sources, which nobody wrote into the text.
        // The link to a file of the organization leads nowhere elsewhere.
        window.global::<crate::ArtifactPanelBridge>().set_copy_text(displayed.body.as_str().into());
    }
}

/// What a report shows, and what was written for it.
fn texts(report: &mut json::Object) -> (String, String) {
    let mut take = |key: &str| match report.remove(key) {
        Some(Value::String(text)) => text,
        other => json::js_string(other.as_ref()),
    };
    let (body, raw) = (take("body"), take("rawSource"));
    let raw = if raw.is_empty() { body.clone() } else { raw };
    (body, raw)
}

/// The text of an artifact that is not on the panel, as its Source there
/// would say it. `origin` is where its links lead to.
pub(crate) fn source_of(row: &Value, origin: &str) -> String {
    let id = row["artifact_id"].as_str().unwrap_or_default();
    let report = crate::artifacts_view::html_report(row, id)
        .or_else(|| crate::artifacts_view::report_detail(row, id, clarp_engine::Hydration::Ready, origin));
    texts(&mut report.unwrap_or_default()).1
}

fn show_pending_report(
    app: &App, window: &AppWindow, id: &str, title: &str, missing_plan: bool, state: &clarp_engine::Hydration,
) {
    use clarp_engine::Hydration;
    let said = match state {
        // i18n: artifact card status: its full content did not load; {} is why
        Hydration::Failed(why) => tr!("Not loaded: {}", why),
        // i18n: artifacts gallery footer while it loads
        _ => tr!("Loading…"),
    };
    let kind = clarp_presenter::artifacts::card_label(if missing_plan { "plan" } else { "report" });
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
    crate::artifact_panel::show_sourced_report(
        app,
        window,
        crate::artifact_panel::ReportSource::Host(id),
        title,
        &said,
        &kind,
        false,
        false,
        0,
        empty_blocks,
        "",
    );
}

#[cfg(test)]
mod report_identity_tests {
    use super::FormContext;
    use serde_json::json;

    #[test]
    fn identical_html_can_have_a_different_owner_version_or_bridge() {
        let row = json!({
            "session":"agent", "version":"one", "type":"html_form", "content":"<p>Same</p>",
            "connect_origins":["https://one.example.org"],
            "answer_schema": {"properties": {"field": {"type":"string"}}}
        });
        let form = FormContext::from_row(&row, "first".to_owned(), true);
        assert!(form == FormContext::from_row(&row, "first".to_owned(), true));
        assert!(form != FormContext::from_row(&row, "second".to_owned(), true));
        assert!(form != FormContext::from_row(&row, "first".to_owned(), false));
        for (field, value) in [
            ("version", json!("two")),
            ("session", json!("other")),
            ("connect_origins", json!(["https://two.example.org"])),
            ("answer_schema", json!({"properties":{}})),
            ("answer_schema", json!({"properties":{"other":{"type":"string"}}})),
            ("read_only", json!(true)),
        ] {
            let mut changed = row.clone();
            changed[field] = value;
            assert!(form != FormContext::from_row(&changed, "first".to_owned(), true), "{field}");
        }
    }
}

#[cfg(test)]
mod source_tests {
    use super::source_of;
    use serde_json::{Value, json};

    fn source(kind: &str, content: &str, more: &Value) -> String {
        let mut row = json!({"artifact_id": "one", "type": kind, "title": "Herons", "content": content});
        for (key, value) in more.as_object().into_iter().flatten() {
            row[key] = value.clone();
        }
        source_of(&row, "")
    }

    #[test]
    fn the_source_of_an_artifact_is_what_was_written_for_it() {
        let text = "# Herons\n\nThey wade, and wait.";
        assert_eq!(source("document", text, &json!({})), text);
        // Its viewer lists the sources below the text. Nobody wrote that list.
        let sources = json!({"sources": [{"title": "The lake", "url": "https://lake.example.test/herons"}]});
        assert_eq!(source("research", text, &sources), text);
        let beside = json!({"beside": {"url": "/v1/media/med_1", "link": "[counts.csv](/v1/media/med_1)"}});
        assert_eq!(source("document", text, &beside), text);
        // A page is read as it is, not as the text that is made of it.
        let page = "<!doctype html><html><body><h1>Herons</h1></body></html>";
        assert_eq!(source("html_report", page, &json!({})), page);
        assert_eq!(source("countdown", "", &json!({"target_at": "2027-06-01T10:00:00Z"})), "");
    }
}
