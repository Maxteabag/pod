use std::cell::RefCell;
use std::rc::Rc;

use clarp_presenter::launch::{self as presenter, StartState};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc};

use crate::commands::open_overlay;
use crate::{App, AppWindow, McpChoice, PastRow, StartAgent, pump_now};
use super::{START, SUGGESTION_TIMER, directory_rows, model, overlay_is, strings};

thread_local! {
    static START_STATE: RefCell<StartState> = RefCell::new(StartState::default());
}

pub(super) fn start_state<R>(act: impl FnOnce(&mut StartState) -> R) -> R {
    START_STATE.with(|s| act(&mut s.borrow_mut()))
}

/// Opens the Start dialog for a new agent named `name`, or to relaunch
/// `replace_session`.
pub fn open_start_agent(app: &Rc<App>, window: &AppWindow, replace_session: &str, name: &str) {
    SUGGESTION_TIMER.with(slint::Timer::stop);
    let (workspace, backend, model, effort, servers) = {
        let engine = app.engine.borrow();
        match engine
            .roster()
            .find(replace_session)
            .filter(|_| !replace_session.is_empty())
        {
            Some(agent) => (
                agent.working_directory.clone(),
                agent.backend.clone(),
                agent.model.clone(),
                agent.effort.clone(),
                agent
                    .mcp_servers
                    .iter()
                    .map(presenter::server_name)
                    .filter(|n| !n.is_empty())
                    .collect(),
            ),
            None => (
                "~".to_owned(),
                engine.last_backend(),
                String::new(),
                String::new(),
                Vec::new(),
            ),
        }
    };
    let workspace = if workspace.is_empty() {
        "~".to_owned()
    } else {
        workspace
    };
    start_state(|s| {
        *s = StartState {
            replace_session: replace_session.to_owned(),
            backend,
            model,
            effort,
            mode: "fresh".into(),
            mcp_servers: servers,
            focus_request: s.focus_request + 1,
            ..StartState::default()
        };
    });
    let globals = window.global::<StartAgent>();
    globals.set_name(name.into());
    globals.set_workspace(workspace.clone().into());
    app.engine.borrow_mut().clear_error();
    app.engine.borrow_mut().load_favorite_paths();
    app.engine.borrow_mut().request_directory_suggestions(&workspace);
    open_overlay(app, window, START);
    pump_now(app);
    show_start(app, window);
    globals.set_focus_request(start_state(|s| s.focus_request));
}

pub fn leave_start(app: &App) {
    SUGGESTION_TIMER.with(slint::Timer::stop);
    app.engine.borrow_mut().clear_start_choices();
}

// A harmless refresh between press and release must keep the pressed
// delegate alive. A different path or server must never inherit the press.
fn sync_choices<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    rows: Vec<T>,
    same_choice: impl Fn(T, &T) -> bool,
    attach: impl FnOnce(ModelRc<T>),
) {
    if current.row_count() == rows.len() && current.iter().zip(&rows).all(|(a, b)| same_choice(a, b)) {
        crate::model_sync::sync_model_rc(&current, rows, attach);
    } else {
        attach(model(rows));
    }
}

pub(super) fn show_start(app: &App, window: &AppWindow) {
    if !overlay_is(app, START) {
        return;
    }
    let engine = app.engine.borrow();
    let globals = window.global::<StartAgent>();
    let vm = start_state(|s| {
        globals.set_tiered(super::reconcile_tier(&engine, &mut s.backend, &mut s.model, &mut s.effort));
        let vm = presenter::project_start(&*engine, s);
        s.backend = vm.resolved_backend.clone();
        vm
    });
    globals.set_relaunch(vm.relaunch);
    sync_choices(
        globals.get_suggestions(), directory_rows(vm.suggestions),
        |a, b| a.path == b.path, |rows| globals.set_suggestions(rows),
    );
    sync_choices(
        globals.get_favorites(), directory_rows(vm.favorites),
        |a, b| a.path == b.path, |rows| globals.set_favorites(rows),
    );
    globals.set_backend_labels(strings(vm.backend_labels));
    globals.set_backend_index(vm.backend_index);
    globals.set_model_labels(strings(vm.model_labels));
    globals.set_model_index(vm.model_index);
    globals.set_effort_labels(strings(vm.effort_labels));
    globals.set_effort_index(vm.effort_index);
    // Keep keyboard focus on the same checkbox when its check changes.
    // A replacement or reordering must not give that focus to a different server.
    let servers: Vec<_> = vm.mcp_servers
        .into_iter()
        .map(|m| McpChoice {
            on: m.on,
            name: m.name.into(),
        })
        .collect();
    sync_choices(
        globals.get_mcp_servers(), servers,
        |a, b| a.name == b.name, |rows| globals.set_mcp_servers(rows),
    );
    globals.set_can_resume(vm.can_resume);
    globals.set_can_fork(vm.can_fork);
    globals.set_mode(vm.mode.into());
    globals.set_past_current(vm.past_current);
    globals.set_past_sessions(model(
        vm.past_sessions
            .into_iter()
            .map(|p| PastRow {
                title: p.title.into(),
                cwd: p.cwd.into(),
            })
            .collect(),
    ));
    globals.set_past_loading(vm.past_loading);
    globals.set_past_ready(vm.past_ready);
    globals.set_error(vm.error.into());
}

pub(super) fn load_past(app: &Rc<App>, window: &AppWindow) {
    let (mode, backend) = start_state(|s| (s.mode.clone(), s.backend.clone()));
    if mode != "fresh" {
        let workspace = window.global::<StartAgent>().get_workspace().to_string();
        app.engine.borrow_mut().load_past_sessions(&workspace, &backend, false);
    }
}

pub(super) fn choose_workspace(app: &Rc<App>, window: &AppWindow, path: &str) {
    SUGGESTION_TIMER.with(slint::Timer::stop);
    let start = window.global::<StartAgent>();
    if start.get_workspace() != path {
        start_state(|s| s.past_session_id.clear());
        start.set_workspace(path.into());
    }
    app.engine.borrow_mut().request_directory_suggestions(path);
    load_past(app, window);
    pump_now(app);
    show_start(app, window);
}

pub(super) fn set_mode(app: &Rc<App>, window: &AppWindow, mode: &str) {
    start_state(|s| {
        s.mode = mode.to_owned();
        s.past_session_id.clear();
    });
    // A pending edit already requests history for the final mode and path.
    if !SUGGESTION_TIMER.with(slint::Timer::running) {
        load_past(app, window);
        pump_now(app);
    }
    show_start(app, window);
}

pub(super) fn start_agent(app: &Rc<App>, window: &AppWindow) {
    show_start(app, window);
    let globals = window.global::<StartAgent>();
    if !globals.get_can_start() {
        return;
    }
    let (name, workspace) = (
        globals.get_name().to_string(),
        globals.get_workspace().to_string(),
    );
    let (backend, model, effort, replace, mode, past, servers) = start_state(|s| {
        (
            s.backend.clone(),
            s.model.clone(),
            s.effort.clone(),
            s.replace_session.clone(),
            s.mode.clone(),
            s.past_session_id.clone(),
            s.mcp_servers.clone(),
        )
    });
    let servers: Vec<Value> = if backend == "claude" {
        servers.into_iter().map(Value::from).collect()
    } else {
        Vec::new()
    };
    app.engine
        .borrow_mut()
        .create_agent(&name, &workspace, &backend, &model, &effort, &replace, &mode, &past, servers);
    pump_now(app);
    show_start(app, window);
}
