//! Global cross-agent Artifacts Library surface (`artifacts_library.slint`):
//! thin Slint bridge bindings over [`clarp_presenter::artifacts_library`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chrono::Utc;
use clarp_engine::{Change, Engine, publications::Kind};
use clarp_presenter::artifacts_library::{self as presenter, ArtifactFilter};
use serde_json::Value;
use slint::{ComponentHandle, Model};

use crate::{App, AppWindow, ArtifactLibraryItem, ArtifactsLibraryBridge, model_sync, pump_now};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArtifactList {
    Updates,
    Publications,
}

/// A second click is a confirmation only for the same row, Host credential
/// and timestamp. Each list keeps its own armed row.
#[derive(PartialEq, Eq)]
pub(crate) struct DeleteTarget {
    list: ArtifactList,
    id: String,
    session: String,
    scope: String,
    pairing: clarp_engine::MediaPairing,
    kind: String,
    version: Option<Value>,
    updated_at: i64,
}

impl DeleteTarget {
    fn read(engine: &Engine, list: ArtifactList, id: &str, session: &str) -> Option<Self> {
        if id.is_empty() || engine.library_discard_pending(session, id) {
            return None;
        }
        let row = match list {
            ArtifactList::Updates => engine.library_artifact(id, session)?,
            ArtifactList::Publications => {
                engine.publications(session).iter()
                    .find(|item| item.artifact_id == id && item.kind != Kind::Decision)?;
                engine.publication_row(session, id)?
            }
        };
        let kind = row["type"].as_str()?;
        if matches!(kind, "" | "decision" | "question") {
            return None;
        }
        let updated_at = row["updated_at"].as_i64()?;
        Some(Self {
            list,
            id: id.to_owned(),
            session: session.to_owned(),
            scope: engine.artifact_host_scope(session)?,
            pairing: engine.media_pairing_for(session)?,
            kind: kind.to_owned(),
            version: row.get("version").cloned(),
            updated_at,
        })
    }

    pub(crate) fn armed_row<'a>(armed: &'a mut Option<Self>, engine: &Engine) -> Option<(&'a str, &'a str)> {
        if armed.as_ref().is_some_and(|target| {
            Self::read(engine, target.list, &target.id, &target.session).as_ref() != Some(target)
        }) {
            *armed = None;
        }
        armed.as_ref().map(|target| (target.id.as_str(), target.session.as_str()))
    }

    pub(crate) fn press(armed: &mut Option<Self>, engine: &mut Engine, list: ArtifactList, id: &str, session: &str) {
        let target = Self::read(engine, list, id, session);
        if let Some(previous) = armed.take()
            && target.as_ref() == Some(&previous)
        {
            engine.discard_library_artifact(session, id, previous.updated_at);
        } else {
            *armed = target;
        }
    }
}

thread_local! {
    static FILTER: Cell<ArtifactFilter> = const { Cell::new(ArtifactFilter::All) };
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static ARMED_DELETE: RefCell<Option<DeleteTarget>> = const { RefCell::new(None) };
    static POLL: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Wires `ArtifactsLibraryBridge` callbacks once when the main window is created.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ArtifactsLibraryBridge>();
    bridge.on_refresh(|| {
        if let Some(app) = crate::app() {
            refresh_now(&app);
        }
    });
    bridge.on_set_filter(|raw| {
        FILTER.with(|f| f.set(ArtifactFilter::parse(&raw)));
        ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            show(&app, &window);
        }
    });
    bridge.on_set_query(|q| {
        QUERY.with(|s| *s.borrow_mut() = q.to_string());
        ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            show(&app, &window);
        }
    });
    bridge.on_open_artifact(|id, session, key| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_artifact(&app, &window, &id, &session, &key);
        }
    });
    bridge.on_open_chat(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::updates_view::open_chat(&app, &window, &session);
        }
    });
    bridge.on_delete_artifact(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            delete_artifact(&app, &window, &id, &session);
        }
    });
    bridge.on_cancel_delete_artifact(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
            show(&app, &window);
        }
    });
}

/// Drops off-surface models and stops background polling when hidden.
pub fn clear_if_hidden(window: &AppWindow) {
    if window.get_surface() == "artifacts" {
        return;
    }
    if POLL.with_borrow_mut(Option::take).is_some() && !crate::artifact_panel::is_open(window) {
        crate::panel_webview::release_blank();
    }
    ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
    let bridge = window.global::<ArtifactsLibraryBridge>();
    model_sync::clear_model_rc(&bridge.get_items(), |m| bridge.set_items(m));
}

pub fn show(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactsLibraryBridge>();
    if window.get_surface() != "artifacts" {
        // Keep the rail current even before the library first opens. Do not
        // sort, clone or build a hidden model for a feed update.
        let badges = clarp_presenter::badges::project_nav_badges(&app.features.borrow(), &*app.engine.borrow());
        if bridge.get_total_count() != badges.artifacts {
            bridge.set_total_count(badges.artifacts);
        }
        clear_if_hidden(window);
        return;
    }
    let filter = FILTER.with(Cell::get);
    let query = QUERY.with(|q| q.borrow().clone());
    let armed = ARMED_DELETE.with_borrow_mut(|slot| {
        DeleteTarget::armed_row(slot, &app.engine.borrow()).map(|(id, session)| (id.to_owned(), session.to_owned()))
    });
    let vm = {
        let engine = app.engine.borrow();
        presenter::project_artifacts_library(
            &*engine,
            filter,
            &query,
            armed.as_ref().map(|(id, _)| id.as_str()),
            Utc::now(),
        )
    };
    let rows: Vec<ArtifactLibraryItem> = vm
        .items
        .into_iter()
        .map(|a| {
            let audio = a.raw_kind == "audio";
            let key = if audio {
                crate::artifacts_view::current_media(&app.engine.borrow(), &a.id).filter(|r| r.session == a.session).map(|r| r.key)
            } else {
                None
            };
            ArtifactLibraryItem {
                can_open: a.can_open && (!audio || key.is_some()),
                player_key: key.unwrap_or_default().into(),
                confirm_delete: a.confirm_delete && armed.as_ref().is_some_and(|(_, session)| *session == a.session),
                deleting: app.engine.borrow().library_discard_pending(&a.session, &a.id),
                id: a.id.into(),
                kind: a.kind.into(),
                raw_kind: a.raw_kind.into(),
                category: a.category.into(),
                tone: a.tone.into(),
                title: a.title.into(),
                summary: a.summary.into(),
                agent_name: a.agent_name.into(),
                session: a.session.into(),
                updated_label: a.updated_label.into(),
                outcome: a.outcome.into(),
                failed: a.failed,
                progress: a.progress.into(),
                can_delete: a.can_delete,
            }
        })
        .collect();
    if rows.iter().any(|r| r.can_open && r.raw_kind == "html_form") {
        crate::panel_webview::prepare_when(|_, window| {
            window.get_surface() == "artifacts"
                && window.global::<ArtifactsLibraryBridge>().get_items().iter()
                    .any(|r| r.can_open && r.raw_kind == "html_form")
        });
    }
    model_sync::sync_model_rc(&bridge.get_items(), rows, |m| bridge.set_items(m));
    if bridge.get_filter().as_str() != vm.filter.as_str() {
        bridge.set_filter(vm.filter.into());
    }
    if bridge.get_query().as_str() != vm.query.as_str() {
        bridge.set_query(vm.query.into());
    }
    if bridge.get_total_count() != vm.total_count {
        bridge.set_total_count(vm.total_count);
    }
    if bridge.get_count_all() != vm.count_all {
        bridge.set_count_all(vm.count_all);
    }
    if bridge.get_count_reports() != vm.count_reports {
        bridge.set_count_reports(vm.count_reports);
    }
    if bridge.get_count_plans() != vm.count_plans {
        bridge.set_count_plans(vm.count_plans);
    }
    if bridge.get_count_decisions() != vm.count_decisions {
        bridge.set_count_decisions(vm.count_decisions);
    }
    if bridge.get_count_media() != vm.count_media {
        bridge.set_count_media(vm.count_media);
    }
    if bridge.get_count_files() != vm.count_files {
        bridge.set_count_files(vm.count_files);
    }
    if bridge.get_loading() != vm.loading {
        bridge.set_loading(vm.loading);
    }
    if bridge.get_error().as_str() != vm.error.as_str() {
        bridge.set_error(vm.error.into());
    }
}

pub fn refresh_now(app: &Rc<App>) {
    app.engine.borrow_mut().load_artifacts_library();
    pump_now(app);
}

pub fn open(app: &App, window: &AppWindow) {
    window.set_surface("artifacts".into());
    crate::updates_view::clear_if_hidden(window);
    crate::teams_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    app.engine.borrow_mut().load_artifacts_library();
    show(app, window);
    crate::motion::sync(app, window);
    window.invoke_focus_artifacts_library();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(10), || {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        if window.get_surface() != "artifacts" {
            POLL.with(|p| p.borrow_mut().take());
            return;
        }
        app.engine.borrow_mut().poll_updates();
        pump_now(&app);
    });
    POLL.with(|p| *p.borrow_mut() = Some(timer));
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes
        .iter()
        .any(|c| matches!(c, Change::Updates | Change::Roster | Change::Connection))
    {
        show(app, window);
    }
}

fn open_artifact(app: &App, window: &AppWindow, artifact_id: &str, session: &str, expected: &str) {
    if artifact_id.is_empty() || window.get_surface() != "artifacts" {
        return;
    }
    let Some(row) = app
        .engine
        .borrow()
        .library_artifact(artifact_id, session)
        .cloned()
    else {
        return;
    };
    if row["type"] == "audio" || !expected.is_empty() {
        let current = crate::artifacts_view::current_media(&app.engine.borrow(), artifact_id);
        if !current.is_some_and(|r| r.session == session && r.kind == crate::playback::Kind::Audio && r.key == expected) {
            crate::artifacts_view::unavailable(app);
            return;
        }
    }
    match row.get("type").and_then(Value::as_str) {
        Some("video" | "audio" | "directory" | "workflow_run") => {
            crate::artifacts_view::open_row(app, window, artifact_id, row);
        }
        _ => crate::artifact_panel::open_artifact_row(app, window, artifact_id, row),
    }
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
