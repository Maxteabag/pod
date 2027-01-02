//! Global cross-agent Artifacts Library surface (`artifacts_library.slint`):
//! thin Slint bridge bindings over [`clarp_presenter::artifacts_library`].

use crate::control::bindings::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use chrono::Utc;
use clarp_core::artifact_libraries::Kind as LibraryKind;
use clarp_core::own_sharing::LeftThere;
use clarp_core::tr;
use clarp_engine::{Change, Engine};
use clarp_presenter::artifacts_library::{self as presenter, ArtifactFilter};
use serde_json::Value;
use slint::{ComponentHandle, Model};

use crate::{
    App, AppWindow, ArtifactLibraryChoice, ArtifactLibraryItem, ArtifactsLibraryBridge, model_sync,
    pump_now,
};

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
    there: LeftThere,
}

impl DeleteTarget {
    fn read(engine: &Engine, list: ArtifactList, id: &str, session: &str) -> Option<Self> {
        if id.is_empty() || engine.library_discard_pending(session, id) {
            return None;
        }
        let row = match list {
            ArtifactList::Updates => engine.library_artifact(id, session)?,
            ArtifactList::Publications => {
                engine
                    .publications(session)
                    .iter()
                    .find(|item| item.artifact_id == id)?;
                engine.publication_row(session, id)?
            }
        };
        let kind = row["type"].as_str()?;
        if kind.is_empty() || clarp_core::artifact_summary::asks_the_user(kind) {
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
            there: LeftThere::of(row),
        })
    }

    /// Others can read what is about to be deleted, and keep it.
    pub(crate) fn stays(armed: &Option<Self>) -> bool {
        armed.as_ref().is_some_and(|target| target.there == LeftThere::Stays)
    }

    pub(crate) fn armed_row<'a>(
        armed: &'a mut Option<Self>,
        engine: &Engine,
    ) -> Option<(&'a str, &'a str)> {
        if armed.as_ref().is_some_and(|target| {
            Self::read(engine, target.list, &target.id, &target.session).as_ref() != Some(target)
        }) {
            *armed = None;
        }
        armed
            .as_ref()
            .map(|target| (target.id.as_str(), target.session.as_str()))
    }

    pub(crate) fn press(
        armed: &mut Option<Self>,
        engine: &mut Engine,
        list: ArtifactList,
        id: &str,
        session: &str,
    ) {
        let target = Self::read(engine, list, id, session);
        // What others read too is thrown away when the person says so.
        if target.as_ref().is_some_and(|target| target.there != LeftThere::Nothing) && !crate::control::at_their_word() {
            return;
        }
        if let Some(previous) = armed.take()
            && target.as_ref() == Some(&previous)
        {
            engine.discard_library_artifact(session, id, previous.updated_at);
        } else {
            *armed = target;
        }
    }
}

struct MoveTarget {
    id: String,
    session: String,
    scope: String,
    sent: bool,
    detail: bool,
}

/// The kind last chosen, kept across visits and restarts.
const FILTER_SETTING: &str = "artifacts/filter";

thread_local! {
    static CREATE_SENT: Cell<bool> = const { Cell::new(false) };
    static MOVE_TARGET: RefCell<Option<MoveTarget>> = const { RefCell::new(None) };
    static FILTER: Cell<ArtifactFilter> = const { Cell::new(ArtifactFilter::All) };
    static QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static ARMED_DELETE: RefCell<Option<DeleteTarget>> = const { RefCell::new(None) };
    static POLL: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Wires `ArtifactsLibraryBridge` callbacks once when the main window is created.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ArtifactsLibraryBridge>();
    bridge.bind_select_library(|key| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            app.engine
                .borrow_mut()
                .select_artifact_library(key.as_str().split_once('/'));
            window
                .global::<ArtifactsLibraryBridge>()
                .set_selected_library(key);
            ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
            show(&app, &window);
            pump_now(&app);
        }
    });
    bridge.bind_create_library(|name| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        if !app.engine.borrow_mut().create_artifact_library(&name) {
            return;
        }
        CREATE_SENT.set(true);
        show(&app, &window);
        pump_now(&app);
    });
    bridge.bind_choose_move(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            choose_move(&app, &window, &id, &session, false);
        }
    });
    bridge.bind_move_to_library(|library| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let sent = MOVE_TARGET.with_borrow_mut(|target| {
                let Some(target) = target else {
                    return false;
                };
                target.sent = app.engine.borrow_mut().move_artifact_to_library(
                    &target.session,
                    &target.id,
                    &library,
                    &target.scope,
                );
                target.sent
            });
            if sent {
                show(&app, &window);
                pump_now(&app);
            }
        }
    });
    bridge.bind_close_library_editor(|| {
        if let Some(window) = crate::window() {
            close_editor(&window.global::<ArtifactsLibraryBridge>());
        }
    });
    bridge.bind_refresh(|| {
        if let Some(app) = crate::app() {
            refresh_now(&app);
        }
    });
    bridge.bind_set_filter(|raw| {
        let filter = ArtifactFilter::parse(&raw);
        FILTER.with(|f| f.set(filter));
        if let Some(app) = crate::app() {
            app.engine
                .borrow_mut()
                .settings_mut()
                .set(FILTER_SETTING, filter.as_str());
        }
        ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            show(&app, &window);
        }
    });
    bridge.bind_set_query(|q| {
        QUERY.with(|s| *s.borrow_mut() = q.to_string());
        ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            show(&app, &window);
        }
    });
    bridge.bind_open_artifact(|id, session, key| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_artifact(&app, &window, &id, &session, &key);
        }
    });
    bridge.bind_open_chat(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::updates_view::open_chat(&app, &window, &session);
        }
    });
    bridge.bind_delete_artifact(|id, session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            delete_artifact(&app, &window, &id, &session);
        }
    });
    bridge.bind_cancel_delete_artifact(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            ARMED_DELETE.with_borrow_mut(|armed| *armed = None);
            show(&app, &window);
        }
    });
}

pub(crate) fn choose_move(
    app: &Rc<App>,
    window: &AppWindow,
    id: &str,
    session: &str,
    detail: bool,
) {
    let scope = {
        let engine = app.engine.borrow();
        if !engine.can_move_artifact_to_library(session)
            || engine.library_action_row(session, id).is_none()
        {
            return;
        }
        let Some(scope) = engine.artifact_host_scope(session) else {
            return;
        };
        scope
    };
    let bridge = window.global::<ArtifactsLibraryBridge>();
    if bridge.get_library_pending() {
        return;
    }
    close_editor(&bridge);
    MOVE_TARGET.with_borrow_mut(|target| {
        *target = Some(MoveTarget {
            id: id.to_owned(),
            session: session.to_owned(),
            scope,
            sent: false,
            detail,
        })
    });
    app.engine.borrow_mut().refresh_library_options(session);
    show(app, window);
    pump_now(app);
}

fn close_editor(bridge: &ArtifactsLibraryBridge) {
    MOVE_TARGET.with_borrow_mut(|target| *target = None);
    CREATE_SENT.set(false);
    bridge.set_creating(false);
    bridge.set_new_library_name("".into());
    bridge.set_moving_title("".into());
    bridge.set_moving_in_detail(false);
    bridge.set_library_error("".into());
    bridge.set_library_pending(false);
    model_sync::clear_model_rc(&bridge.get_move_libraries(), |m| {
        bridge.set_move_libraries(m)
    });
}

fn show_libraries(engine: &Engine, bridge: &ArtifactsLibraryBridge, detail: Option<(&str, &str)>) {
    let choices = presenter::library_choices(engine, engine.artifact_library_catalogs());
    let row = |choice: &presenter::LibraryChoice| {
        let label = if choice.host == engine.server_id() || choice.host.is_empty() {
            choice.row.name.clone()
        } else {
            let hosts = engine.peer_hosts();
            let host = hosts
                .iter()
                .find(|(id, _)| id == &choice.host)
                .map_or(choice.host.as_str(), |(_, label)| label.as_str());
            // i18n: Artifacts Library, menu choice: {0} is a kind of artifact or a library, {1} how many it holds
            tr!("{0} ({1})", choice.row.name, host)
        };
        ArtifactLibraryChoice {
            id: choice.row.library_id.as_str().into(),
            name: label.into(),
        }
    };
    let (custom, agents): (Vec<_>, Vec<_>) = choices
        .iter()
        .partition(|c| c.row.kind == LibraryKind::Custom);
    // i18n: Artifacts Library, first choice of the menu of agents and custom libraries: no filter
    let everyone = if custom.is_empty() {
        tr!("All agents")
    } else {
        // i18n: Artifacts Library, menu choice: show every library
        tr!("All libraries")
    };
    let listed = custom.iter().chain(&agents);
    let keys: Vec<String> = std::iter::once(String::new())
        .chain(
            listed
                .clone()
                .map(|c| format!("{}/{}", c.host, c.row.library_id)),
        )
        .collect();
    let labels = std::iter::once(everyone).chain(listed.map(|c| row(c).name.to_string()));
    let selected = bridge.get_selected_library();
    let index = keys
        .iter()
        .position(|key| *key == selected.as_str())
        .map_or(-1, |i| i as i32);
    model_sync::sync_strings(&bridge.get_library_labels(), labels, |m| {
        bridge.set_library_labels(m)
    });
    model_sync::sync_strings(&bridge.get_library_keys(), keys, |m| {
        bridge.set_library_keys(m)
    });
    bridge.set_library_index(index);
    bridge.set_can_create(engine.can_create_artifact_library());

    let mut close = false;
    MOVE_TARGET.with_borrow(|target| {
        if let Some(target) = target {
            if target.detail && detail != Some((target.id.as_str(), target.session.as_str())) {
                close = true;
                return;
            }
            let artifact = engine.library_action_row(&target.session, &target.id);
            if engine.artifact_host_scope(&target.session).as_deref() != Some(&target.scope) {
                close = true;
                return;
            }
            let (pending, error) = engine.artifact_library_status(Some(&target.session));
            if target.sent && !pending && error.is_empty() {
                close = true;
                return;
            }
            let Some(artifact) = artifact else {
                close = true;
                return;
            };
            let title = artifact["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or_else(|| tr!("Artifact"), str::to_owned);
            bridge.set_moving_title(title.into());
            bridge.set_moving_in_detail(target.detail);
            bridge.set_library_pending(pending);
            bridge.set_library_error(if target.sent { error } else { "" }.into());
            let current = artifact["library_id"].as_str().unwrap_or_default();
            let owner = artifact["agent_id"].as_str().unwrap_or_default();
            let host = clarp_core::all_hosts::split(&target.session)
                .map_or(engine.server_id(), |(host, _)| host);
            let mut destinations = Vec::new();
            if !current.is_empty() && current != format!("agent:{owner}") {
                let name = artifact["agent_name"].as_str().filter(|s| !s.is_empty());
                let label = name.map_or_else(
                    || tr!("Owning agent’s library"),
                    |name| tr!("{}’s library", name),
                );
                destinations.push(ArtifactLibraryChoice {
                    name: label.into(),
                    ..Default::default()
                });
            }
            destinations.extend(
                custom
                    .iter()
                    .filter(|c| c.host == host && c.row.library_id != current)
                    .map(|c| row(c)),
            );
            model_sync::sync_model_rc(&bridge.get_move_libraries(), destinations, |m| {
                bridge.set_move_libraries(m)
            });
        } else if bridge.get_creating() {
            let (pending, error) = engine.artifact_library_status(None);
            bridge.set_library_pending(pending);
            bridge.set_library_error(if CREATE_SENT.get() { error } else { "" }.into());
            close = !pending && error.is_empty() && CREATE_SENT.get();
        }
    });
    if close {
        close_editor(bridge);
    }
}

/// The menu of kinds: every kind, then the ones that have artifacts. The
/// chosen one stays listed when a search leaves it empty.
fn kind_choices(
    counts: &[(ArtifactFilter, i32)],
    chosen: ArtifactFilter,
) -> Vec<(ArtifactFilter, String)> {
    let label = |kind| match kind {
        // i18n: Artifacts Library, menu of kinds: no filter
        ArtifactFilter::All => tr!("All kinds"),
        // i18n: Artifacts Library, menu of kinds: reports, documents, and research
        ArtifactFilter::Reports => tr!("Reports"),
        // i18n: Artifacts Library, menu of kinds: plans and interactive forms
        ArtifactFilter::Plans => tr!("Plans and forms"),
        // i18n: Artifacts Library, menu of kinds: images, videos, audio, and stories
        ArtifactFilter::Media => tr!("Media"),
        // i18n: Artifacts Library, menu of kinds: PDFs, downloadable files, and folders
        ArtifactFilter::Files => tr!("Files"),
    };
    std::iter::once(ArtifactFilter::All)
        .chain(
            counts
                .iter()
                .filter(|(kind, count)| *count > 0 || *kind == chosen)
                .map(|(kind, _)| *kind),
        )
        .map(|kind| (kind, label(kind)))
        .collect()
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
    if !bridge.get_moving_in_detail()
        && (bridge.get_creating() || !bridge.get_moving_title().is_empty())
    {
        close_editor(&bridge);
    }
}

pub fn show(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactsLibraryBridge>();
    let detail = crate::artifact_panel::library_target(app, window);
    window
        .global::<crate::ArtifactPanelBridge>()
        .set_can_move_library(detail.is_some());
    let detail_ref = detail
        .as_ref()
        .map(|(id, session)| (id.as_str(), session.as_str()));
    if window.get_surface() != "artifacts" {
        if MOVE_TARGET.with_borrow(|target| target.as_ref().is_some_and(|target| target.detail)) {
            show_libraries(&app.engine.borrow(), &bridge, detail_ref);
        }
        // Keep the rail current even before the library first opens. Do not
        // sort, clone or build a hidden model for a feed update.
        let badges = clarp_presenter::badges::project_nav_badges(
            &app.features.borrow(),
            &*app.engine.borrow(),
        );
        if bridge.get_total_count() != badges.artifacts {
            bridge.set_total_count(badges.artifacts);
        }
        clear_if_hidden(window);
        return;
    }
    show_libraries(&app.engine.borrow(), &bridge, detail_ref);
    let selected = bridge.get_selected_library();
    let filter = FILTER.with(Cell::get);
    let query = QUERY.with(|q| q.borrow().clone());
    let armed = ARMED_DELETE.with_borrow_mut(|slot| {
        DeleteTarget::armed_row(slot, &app.engine.borrow())
            .map(|(id, session)| (id.to_owned(), session.to_owned()))
    });
    let vm = {
        let engine = app.engine.borrow();
        presenter::project_library_selection(
            &*engine,
            filter,
            &query,
            armed.as_ref().map(|(id, _)| id.as_str()),
            Utc::now(),
            selected.as_str().split_once('/'),
        )
    };
    let vm_counts = [
        (ArtifactFilter::Reports, vm.count_reports),
        (ArtifactFilter::Plans, vm.count_plans),
        (ArtifactFilter::Media, vm.count_media),
        (ArtifactFilter::Files, vm.count_files),
    ];
    let rows: Vec<ArtifactLibraryItem> = vm
        .items
        .into_iter()
        .map(|a| {
            let audio = a.raw_kind == "audio";
            let key = if audio {
                crate::artifacts_view::current_media(&app.engine.borrow(), &a.id)
                    .filter(|r| r.session == a.session)
                    .map(|r| r.key)
            } else {
                None
            };
            ArtifactLibraryItem {
                can_open: a.can_open && (!audio || key.is_some()),
                player_key: key.unwrap_or_default().into(),
                confirm_delete: a.confirm_delete
                    && armed
                        .as_ref()
                        .is_some_and(|(_, session)| *session == a.session),
                deleting: app
                    .engine
                    .borrow()
                    .library_discard_pending(&a.session, &a.id),
                id: a.id.into(),
                kind: a.kind.into(),
                raw_kind: a.raw_kind.into(),
                title: a.title.into(),
                summary: a.summary.into(),
                agent_name: a.agent_name.into(),
                library_name: a.library_name.into(),
                custom_library: !a.library_id.starts_with("agent:"),
                can_move: app.engine.borrow().can_move_artifact_to_library(&a.session),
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
                && window
                    .global::<ArtifactsLibraryBridge>()
                    .get_items()
                    .iter()
                    .any(|r| r.can_open && r.raw_kind == "html_form")
        });
    }
    model_sync::sync_model_rc(&bridge.get_items(), rows, |m| bridge.set_items(m));
    bridge.set_delete_stays(ARMED_DELETE.with_borrow(DeleteTarget::stays));
    if bridge.get_filter().as_str() != vm.filter.as_str() {
        bridge.set_filter(vm.filter.into());
    }
    if bridge.get_query().as_str() != vm.query.as_str() {
        bridge.set_query(vm.query.into());
    }
    if bridge.get_total_count() != vm.total_count {
        bridge.set_total_count(vm.total_count);
    }
    let kinds = kind_choices(&vm_counts, filter);
    let index = kinds
        .iter()
        .position(|(kind, _)| *kind == filter)
        .map_or(0, |i| i as i32);
    model_sync::sync_strings(
        &bridge.get_kind_labels(),
        kinds.iter().map(|(_, label)| label.clone()),
        |m| bridge.set_kind_labels(m),
    );
    model_sync::sync_strings(
        &bridge.get_kind_ids(),
        kinds.iter().map(|(kind, _)| kind.as_str()),
        |m| bridge.set_kind_ids(m),
    );
    bridge.set_kind_index(index);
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
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    FILTER.set(ArtifactFilter::parse(
        &app.engine.borrow().settings().string(FILTER_SETTING, "all"),
    ));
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
        app.engine.borrow_mut().poll_artifacts_library();
        pump_now(&app);
    });
    POLL.with(|p| *p.borrow_mut() = Some(timer));
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes.iter().any(|c| {
        matches!(
            c,
            Change::Updates | Change::Roster | Change::Connection | Change::ServerInfo
        )
    }) {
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
        if !current.is_some_and(|r| {
            r.session == session && r.kind == crate::playback::Kind::Audio && r.key == expected
        }) {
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
        DeleteTarget::press(
            armed,
            &mut app.engine.borrow_mut(),
            ArtifactList::Updates,
            artifact_id,
            session,
        );
    });
    show(app, window);
    if ARMED_DELETE.with_borrow(Option::is_none) {
        pump_now(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_menu_lists_only_kinds_that_exist() {
        let counts = [
            (ArtifactFilter::Reports, 7),
            (ArtifactFilter::Plans, 0),
            (ArtifactFilter::Media, 0),
        ];
        let kinds = |chosen| {
            kind_choices(&counts, chosen)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(ArtifactFilter::All),
            [ArtifactFilter::All, ArtifactFilter::Reports]
        );
        assert_eq!(
            kinds(ArtifactFilter::Media),
            [
                ArtifactFilter::All,
                ArtifactFilter::Reports,
                ArtifactFilter::Media
            ]
        );
    }
}
