use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::protocol::{Agent, backend_name};
use clarp_core::tr;
use clarp_engine::Engine;
use clarp_presenter::launch::{self as presenter, StartState};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc};

use super::{START, SUGGESTION_TIMER, directory_rows, model, overlay_is};
use crate::commands::{close_overlay, open_overlay};
use crate::model_sync::sync_strings;
use crate::{App, AppWindow, McpChoice, PastRow, StartAgent, pump_now};

// A draft stays with the Host that opened it, including during a reconnect.
#[derive(Default)]
struct StartHost {
    address: String,
    id: Option<String>,
    agent_id: Option<String>,
    provisional: Option<RelaunchProfile>,
    waiting: bool,
    pending: Lookup,
}

// A live identity check briefly pauses dispatch. Only opening the dialog
// or resetting the endpoint invalidates all choices. Each broader lookup
// includes the ones above it.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Lookup {
    #[default]
    None,
    History,
    Workspace,
    All,
}

fn defer(lookup: Lookup) {
    START_HOST.with_borrow_mut(|host| host.pending = host.pending.max(lookup));
}

// If we opened from a snapshot that raced server-info, compare just the
// fields copied into the draft once the verified roster arrives. A new
// message or a change to the running state leaves the draft intact.
#[derive(Clone, Default, PartialEq)]
struct RelaunchProfile {
    persona: String,
    workspace: String,
    backend: String,
    model: String,
    effort: String,
    servers: Vec<String>,
}

impl From<&Agent> for RelaunchProfile {
    fn from(agent: &Agent) -> Self {
        Self {
            persona: agent.persona.clone(),
            workspace: agent.working_directory.clone(),
            backend: agent.backend.clone(),
            model: agent.model.clone(),
            effort: agent.effort.clone(),
            servers: agent
                .mcp_servers
                .iter()
                .map(presenter::server_name)
                .filter(|n| !n.is_empty())
                .collect(),
        }
    }
}

#[derive(PartialEq, Eq)]
enum Owner {
    Waiting,
    Current,
    Replaced,
}

impl StartHost {
    fn status(&self, engine: &Engine, session: &str) -> Owner {
        if self.address != engine.base_url() {
            return Owner::Replaced;
        }
        let Some(id) = engine.confirmed_server_id() else {
            return Owner::Waiting;
        };
        if self.id.as_deref().is_some_and(|original| original != id) {
            return Owner::Replaced;
        }
        if session.is_empty() {
            return Owner::Current;
        }
        // A cached profile without a known owner must never adopt the
        // first server to answer. A reused session name is not enough either.
        if self.id.is_none() || self.agent_id.is_none() {
            return Owner::Replaced;
        }
        if !engine.relaunch_roster_ready() {
            return Owner::Waiting;
        }
        let Some(agent) = engine.relaunch_agent(session) else {
            return Owner::Replaced;
        };
        if self.agent_id.as_ref() != Some(&agent.agent_id)
            || self
                .provisional
                .as_ref()
                .is_some_and(|profile| *profile != RelaunchProfile::from(agent))
        {
            return Owner::Replaced;
        }
        Owner::Current
    }
}

fn owner(engine: &Engine) -> Owner {
    START_HOST.with_borrow(|host| start_state(|s| host.status(engine, &s.replace_session)))
}

thread_local! {
    static START_HOST: RefCell<StartHost> = RefCell::new(StartHost::default());
    static START_STATE: RefCell<StartState> = RefCell::new(StartState::default());
}

pub(super) fn start_state<R>(act: impl FnOnce(&mut StartState) -> R) -> R {
    START_STATE.with(|s| act(&mut s.borrow_mut()))
}

/// Opens the Start dialog for a new agent named `name`, or to relaunch
/// `replace_session`.
pub fn open_start_agent(app: &Rc<App>, window: &AppWindow, replace_session: &str, name: &str) {
    if clarp_core::all_hosts::is_peer_session(replace_session) {
        // i18n: Profile, Relaunch opens on the connected Host
        let hint = tr!("Switch to this agent’s Host to relaunch it.");
        if overlay_is(app, "profile") {
            crate::profile_view::close(app, window);
        }
        app.engine.borrow_mut().report_error(&hint);
        pump_now(app);
        return;
    }
    let (profile, host) = {
        let engine = app.engine.borrow();
        let agent = engine.relaunch_agent(replace_session);
        let profile = agent
            .map(RelaunchProfile::from)
            .unwrap_or_else(|| RelaunchProfile {
                backend: engine.last_backend(),
                ..Default::default()
            });
        // Pin a retained profile to the Host that last validated its roster.
        // An initial, provisional row must also match the verified profile.
        let confirmed = engine.confirmed_server_id();
        let owner = if replace_session.is_empty() {
            confirmed
        } else {
            engine.relaunch_roster_id().or(confirmed)
        };
        let id = owner.map(str::to_owned).or_else(|| {
            engine
                .saved_hosts()
                .into_iter()
                .find(|h| h.url == engine.base_url() && !h.server_id.is_empty())
                .map(|h| h.server_id)
        });
        let host = StartHost {
            address: engine.base_url().to_owned(),
            id,
            agent_id: agent.map(|a| a.agent_id.clone()),
            provisional: (agent.is_some() && !engine.relaunch_roster_ready())
                .then(|| profile.clone()),
            waiting: true,
            pending: Lookup::All,
        };
        (profile, host)
    };
    SUGGESTION_TIMER.with(slint::Timer::stop);
    START_HOST.replace(host);
    start_state(|s| {
        *s = StartState {
            replace_session: replace_session.to_owned(),
            backend: profile.backend,
            model: profile.model,
            effort: profile.effort,
            mode: "fresh".into(),
            mcp_servers: profile.servers,
            focus_request: s.focus_request + 1,
            ..StartState::default()
        };
    });
    let globals = window.global::<StartAgent>();
    globals.set_name(name.into());
    globals.set_workspace(if profile.workspace.is_empty() {
        "~".into()
    } else {
        profile.workspace.into()
    });
    {
        let mut engine = app.engine.borrow_mut();
        engine.clear_error();
        engine.retry_failed_launch_catalog();
    }
    open_overlay(app, window, START);
    pump_now(app);
    show_start(app, window);
    globals.set_focus_request(start_state(|s| s.focus_request));
}

fn waiting_for_host() -> bool {
    START_HOST.with_borrow(|host| host.waiting)
}

pub fn refresh_start_host(app: &App, window: &AppWindow, endpoint_changed: bool) {
    if endpoint_changed {
        SUGGESTION_TIMER.with(slint::Timer::stop);
        START_HOST.with_borrow_mut(|host| {
            host.waiting = true;
            host.pending = Lookup::All;
        });
    }
    show_start(app, window);
}

pub fn leave_start(app: &App) {
    START_HOST.take();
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
    if current.row_count() == rows.len()
        && current.iter().zip(&rows).all(|(a, b)| same_choice(a, b))
    {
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
    let id = engine.confirmed_server_id();
    let ready = match owner(&engine) {
        Owner::Replaced => {
            drop(engine);
            let relaunch = start_state(|s| !s.replace_session.is_empty());
            close_overlay(app, window);
            if relaunch && app.engine.borrow().error().is_empty() {
                // i18n: Relaunch, a different Host or agent now owns the session
                let hint = tr!("The agent changed. Reopen its profile to relaunch it.");
                app.engine.borrow_mut().report_error(&hint);
                // Projection can run inside a pump. Flush the new banner
                // on the next turn even if no more replies are coming.
                let _ = slint::invoke_from_event_loop(crate::pump);
            }
            return;
        }
        Owner::Waiting => false,
        Owner::Current => true,
    };
    // Folders belong to the Host, history also depends on its current
    // provider catalog. A slow catalog must not stall folder navigation.
    let catalog_ready = engine.model_catalog_loaded();
    let fresh = engine.fresh_catalog_available();
    let lookup = START_HOST.with_borrow_mut(|host| {
        if ready && let Some(id) = id {
            host.id.get_or_insert_with(|| id.to_owned());
            host.provisional = None;
        }
        host.waiting = !ready;
        if !ready {
            return Lookup::None;
        }
        if catalog_ready {
            std::mem::take(&mut host.pending)
        } else if host.pending >= Lookup::Workspace {
            std::mem::replace(&mut host.pending, Lookup::History)
        } else {
            host.pending = Lookup::History;
            Lookup::None
        }
    });
    let globals = window.global::<StartAgent>();
    let (mut vm, changed_backend) = start_state(|s| {
        if waiting_for_host() || !catalog_ready {
            // A cached list or the offline defaults can omit a relaunch
            // target. Never write that provisional fallback over its draft.
            let vm = presenter::project_start(&*engine, s);
            if fresh && s.backend.is_empty() && s.replace_session.is_empty() {
                s.backend.clone_from(&vm.resolved_backend);
            }
            return (vm, false);
        }
        let prior = s.backend.clone();
        globals.set_tiered(super::reconcile_tier(
            &engine,
            &mut s.backend,
            &mut s.model,
            &mut s.effort,
        ));
        let vm = presenter::project_start(&*engine, s);
        if s.backend != vm.resolved_backend {
            s.model.clear();
            s.effort.clear();
            s.backend = vm.resolved_backend.clone();
        }
        let changed = prior != s.backend;
        if changed {
            s.past_session_id.clear();
        }
        (vm, changed)
    });
    drop(engine);
    if lookup >= Lookup::Workspace {
        SUGGESTION_TIMER.with(slint::Timer::stop);
        load_workspace(app, window, lookup == Lookup::All);
    } else if (lookup == Lookup::History || changed_backend)
        && !SUGGESTION_TIMER.with(slint::Timer::running)
    {
        load_past(app, window);
    }
    if lookup != Lookup::None || changed_backend {
        vm = start_state(|s| presenter::project_start(&*app.engine.borrow(), s));
    }
    // Apply this to the final projection. Loading folders above may
    // have rebuilt it while a provider is still missing from the catalog.
    let matches_draft = start_state(|s| s.backend == vm.resolved_backend);
    if !matches_draft {
        let pending = waiting_for_host() || app.engine.borrow().model_catalog_pending();
        let status = if pending {
            // i18n: Start agent dialog, waiting for the Host's providers
            tr!("Loading…")
        } else {
            // i18n: Start agent dialog, the saved backend is missing
            tr!("Unavailable")
        };
        start_state(|s| {
            let label = if s.backend.is_empty() {
                status
            } else {
                format!("{} · {status}", backend_name(&s.backend))
            };
            globals.set_backend_preview(label.into());
            globals.set_model_preview(if s.model.is_empty() {
                // i18n: Start agent dialog, no explicit model was selected
                tr!("Default").into()
            } else {
                s.model.as_str().into()
            });
        });
        vm.backend_index = -1;
        vm.model_index = -1;
        vm.model_ids.clear();
        vm.model_labels.clear();
        vm.effort_ids.clear();
        vm.effort_labels.clear();
        vm.mcp_servers.clear();
        vm.can_resume = false;
        vm.can_fork = false;
    } else {
        globals.set_backend_preview(Default::default());
        globals.set_model_preview(Default::default());
    }
    globals.set_editing_workspace(SUGGESTION_TIMER.with(slint::Timer::running));
    globals.set_suggestions_loading(app.engine.borrow().directory_suggestions_loading());
    globals.set_relaunch(vm.relaunch);
    sync_choices(
        globals.get_suggestions(),
        directory_rows(vm.suggestions),
        |a, b| a.path == b.path,
        |rows| globals.set_suggestions(rows),
    );
    sync_choices(
        globals.get_favorites(),
        directory_rows(vm.favorites),
        |a, b| a.path == b.path,
        |rows| globals.set_favorites(rows),
    );
    globals.set_choice_provider(vm.resolved_backend.as_str().into());
    globals.set_choice_model(start_state(|s| s.model.as_str().into()));
    sync_strings(&globals.get_backend_ids(), vm.backend_ids, |v| {
        globals.set_backend_ids(v)
    });
    sync_strings(&globals.get_backend_labels(), vm.backend_labels, |v| {
        globals.set_backend_labels(v)
    });
    globals.set_backend_index(vm.backend_index);
    sync_strings(&globals.get_model_ids(), vm.model_ids, |v| {
        globals.set_model_ids(v)
    });
    sync_strings(&globals.get_model_labels(), vm.model_labels, |v| {
        globals.set_model_labels(v)
    });
    globals.set_model_index(vm.model_index);
    sync_strings(&globals.get_effort_ids(), vm.effort_ids, |v| {
        globals.set_effort_ids(v)
    });
    sync_strings(&globals.get_effort_labels(), vm.effort_labels, |v| {
        globals.set_effort_labels(v)
    });
    globals.set_effort_index(vm.effort_index);
    // Keep keyboard focus on the same checkbox when its check changes.
    // A replacement or reordering must not give that focus to a different server.
    let servers: Vec<_> = vm
        .mcp_servers
        .into_iter()
        .map(|m| McpChoice {
            on: m.on,
            name: m.name.into(),
        })
        .collect();
    sync_choices(
        globals.get_mcp_servers(),
        servers,
        |a, b| a.name == b.name,
        |rows| globals.set_mcp_servers(rows),
    );
    globals.set_can_resume(vm.can_resume);
    globals.set_can_fork(vm.can_fork);
    globals.set_mode(vm.mode.as_str().into());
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
    let supported = match vm.mode.as_str() {
        "resume" => catalog_ready && vm.can_resume,
        "fork" => catalog_ready && vm.can_fork,
        _ => fresh && matches_draft,
    };
    globals.set_past_ready(vm.past_ready && supported && !waiting_for_host());
    globals.set_error(vm.error.into());
}

fn load_past(app: &App, window: &AppWindow) {
    let mut engine = app.engine.borrow_mut();
    if waiting_for_host() || owner(&engine) != Owner::Current {
        defer(Lookup::History);
        return;
    }
    let (mode, backend) = start_state(|s| (s.mode.clone(), s.backend.clone()));
    let offered = match mode.as_str() {
        "resume" => engine.backend_supports_resume(&backend),
        "fork" => engine.backend_supports_fork(&backend),
        _ => false,
    };
    if offered && engine.model_catalog_loaded() {
        let workspace = window.global::<StartAgent>().get_workspace();
        engine.load_past_sessions(&workspace, &backend, false);
    }
}

pub(super) fn load_workspace(app: &App, window: &AppWindow, include_favorites: bool) {
    if !overlay_is(app, START) {
        return;
    }
    // The edit timer can run before a pending endpoint change is projected.
    if waiting_for_host() || owner(&app.engine.borrow()) != Owner::Current {
        defer(if include_favorites {
            Lookup::All
        } else {
            Lookup::Workspace
        });
        return;
    }
    if include_favorites {
        app.engine.borrow_mut().load_favorite_paths();
    }
    let workspace = window.global::<StartAgent>().get_workspace();
    app.engine
        .borrow_mut()
        .request_directory_suggestions(&workspace);
    load_past(app, window);
}

pub(super) fn choose_workspace(app: &Rc<App>, window: &AppWindow, path: &str) {
    if !overlay_is(app, START) || waiting_for_host() {
        return;
    }
    SUGGESTION_TIMER.with(slint::Timer::stop);
    let start = window.global::<StartAgent>();
    if start.get_workspace() != path {
        start_state(|s| s.past_session_id.clear());
        start.set_workspace(path.into());
    }
    load_workspace(app, window, false);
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
    if !overlay_is(app, START) || !globals.get_can_start() {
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
    app.engine.borrow_mut().create_agent(
        &name, &workspace, &backend, &model, &effort, &replace, &mode, &past, servers,
    );
    pump_now(app);
    show_start(app, window);
}
