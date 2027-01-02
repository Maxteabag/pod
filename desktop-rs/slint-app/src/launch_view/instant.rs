use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::panes::Content;
use clarp_core::tr;
use clarp_engine::{Engine, keeps_some};
use clarp_net::by_agent;
use clarp_presenter::launch as presenter;
use slint::ComponentHandle;

use crate::{App, AppWindow, LaunchHub, pump_now};
use super::{HUB, close_hub, hub, open_hub, overlay_is, show, strings};

/// What was written for a new chat, until that chat is there.
pub(super) struct Prompt {
    pub(super) text: String,
    /// An agent wrote it, or had the app send it.
    agents: bool,
}

#[derive(Default)]
pub(super) struct InstantState {
    pub(super) open: bool,
    pub(super) submitting: bool,
    pub(super) backend: String,
    pub(super) model: String,
    pub(super) effort: String,
    pub(super) directory: String,
    pub(super) persona: String,
    pub(super) prior_pane: Option<(String, Content)>,
    pub(super) pending_prompt: Option<Prompt>,
    pub(super) error: String,
    /// What stands in the composer.
    written: String,
    /// An agent wrote in it, and some of that may still be there.
    agents: bool,
    /// An agent had the app start the chat.
    pub(super) started_for_agent: bool,
}

thread_local! {
    static INSTANT_STATE: RefCell<InstantState> = RefCell::new(InstantState::default());
}

pub(super) fn instant<R>(act: impl FnOnce(&mut InstantState) -> R) -> R {
    INSTANT_STATE.with(|s| act(&mut s.borrow_mut()))
}

pub fn is_instant_open() -> bool {
    instant(|s| s.open)
}

/// The canvas's composer now says this. It is nobody's draft yet.
pub fn instant_written(text: &str) {
    instant(|s| {
        s.agents = !text.is_empty() && (by_agent::acts() || s.agents && keeps_some(&s.written, text));
        text.clone_into(&mut s.written);
    });
}

pub fn instant_llm(engine: &Engine) -> (String, String, String) {
    instant(|s| {
        let backend = if s.backend.is_empty() {
            presenter::default_backend_for(engine)
        } else {
            s.backend.clone()
        };
        (backend, s.model.clone(), s.effort.clone())
    })
}

pub fn instant_model_pill(engine: &Engine) -> String {
    let (backend, model, effort) = instant_llm(engine);
    presenter::instant_model_pill(engine, &backend, &model, &effort)
}

pub fn set_instant_backend(app: &Rc<App>, window: &AppWindow, backend: &str) {
    instant(|s| {
        if s.backend != backend {
            s.backend = backend.to_owned();
            s.model.clear();
            s.effort.clear();
        }
    });
    show_instant(app, window);
    crate::mention_view::sync_model_pill(app, window);
}

pub fn set_instant_model(app: &Rc<App>, window: &AppWindow, model: &str) {
    instant(|s| {
        s.model = model.to_owned();
        s.effort.clear();
    });
    show_instant(app, window);
    crate::mention_view::sync_model_pill(app, window);
}

pub fn set_instant_effort(app: &Rc<App>, window: &AppWindow, effort: &str) {
    instant(|s| s.effort = effort.to_owned());
    show_instant(app, window);
    crate::mention_view::sync_model_pill(app, window);
}

pub(super) fn show_instant(app: &App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let globals = window.global::<LaunchHub>();
    let (open, submitting, error, vm) = instant(|s| {
        globals.set_instant_tiered(super::reconcile_tier(&engine, &mut s.backend, &mut s.model, &mut s.effort));
        let vm = presenter::project_instant(
            &*engine,
            &s.backend,
            &s.model,
            &s.effort,
            &s.directory,
            &s.persona,
        );
        s.backend = vm.resolved_backend.clone();
        s.directory = vm.resolved_directory.clone();
        s.persona = vm.resolved_persona.clone();
        (s.open, s.submitting, s.error.clone(), vm)
    });
    globals.set_connected(vm.connected);
    globals.set_instant_open(open);
    globals.set_instant_backend_label(vm.backend_label.into());
    let offered = presenter::providers(&*engine);
    let current = offered.iter().position(|(id, _)| *id == vm.resolved_backend);
    globals.set_instant_providers(strings(offered.into_iter().map(|(_, label)| label)));
    globals.set_instant_provider_index(current.map_or(-1, |i| i as i32));
    globals.set_instant_backend(vm.resolved_backend.into());
    globals.set_instant_model_label(vm.model_label.into());
    globals.set_instant_directory(vm.resolved_directory.into());
    globals.set_instant_directory_short(vm.directory_short.into());
    globals.set_instant_persona(vm.resolved_persona.into());
    globals.set_instant_personas(strings(vm.personas));
    globals.set_instant_persona_index(vm.persona_index);
    globals.set_instant_launching(submitting);
    globals.set_instant_error(error.into());
}

/// Opens the zero-friction Instant New Chat Canvas inside the active chat pane,
/// focusing the cursor straight into the floating pill composer.
pub fn open_instant(app: &Rc<App>, window: &AppWindow) {
    if window.get_surface() != "chats" {
        window.set_surface("chats".into());
        crate::updates_view::clear_if_hidden(window);
        crate::artifacts_library_view::clear_if_hidden(window);
        crate::intentions_view::clear_if_hidden(window);
        crate::dashboards_view::clear_if_hidden(window);
    }
    if overlay_is(app, HUB) {
        close_hub(app, window);
    }
    if is_instant_open() {
        app.focus_composer();
        return;
    }
    let (directory, backend) = {
        let engine = app.engine.borrow();
        let dir = engine.last_working_directory();
        (
            if dir.is_empty() { "~".into() } else { dir },
            presenter::default_backend_for(&*engine),
        )
    };
    let active_pane = app.active_id();
    let prev_draft = app.content_of(&active_pane).map(|content| (active_pane.to_string(), content));
    instant(|s| {
        s.open = true;
        s.submitting = false;
        s.backend = backend;
        s.model.clear();
        s.effort.clear();
        s.directory = directory;
        s.persona.clear();
        s.pending_prompt = None;
        s.error.clear();
        if let Some(saved) = prev_draft {
            s.prior_pane = Some(saved);
        }
    });
    if !active_pane.is_empty() {
        app.set_draft_at(&active_pane, "", 0);
    }
    app.engine.borrow_mut().clear_error();
    show_instant(app, window);
    crate::mention_view::sync_model_pill(app, window);
    app.focus_composer();
}

/// Closes the Instant New Chat Canvas and restores any prior chat's draft.
pub fn close_instant(app: &Rc<App>, window: &AppWindow) {
    let saved = instant(|s| {
        if !s.open {
            return None;
        }
        s.open = false;
        s.submitting = false;
        s.pending_prompt = None;
        s.error.clear();
        s.prior_pane.take()
    });
    window.global::<LaunchHub>().set_instant_open(false);
    if let Some((pane_id, content)) = saved
        && app.content_of(&pane_id).as_ref() == Some(&content)
    {
        let draft = content.chat().map(|chat| app.engine.borrow().draft(chat)).unwrap_or_default();
        app.set_draft_at(&pane_id, &draft, draft.len());
    }
    crate::mention_view::sync_model_pill(app, window);
}

/// Opens the full advanced `NewSessionHub` modal, carrying over the Instant
/// Canvas's backend, model, effort, and working directory.
pub fn open_advanced_from_instant(app: &Rc<App>, window: &AppWindow) {
    let (backend, model, effort, directory) = instant(|s| {
        (
            s.backend.clone(),
            s.model.clone(),
            s.effort.clone(),
            s.directory.clone(),
        )
    });
    close_instant(app, window);
    open_hub(app, window);
    hub(|s| {
        if !backend.is_empty() {
            s.backend = backend;
        }
        s.model = model;
        s.effort = effort;
        if !directory.is_empty() {
            s.directory = directory;
        }
    });
    show(app, window);
}

pub fn pick_instant_folder() {
    let spawned = std::thread::Builder::new()
        .name("instant-folder-dialog".into())
        .spawn(move || {
            // i18n: Instant New Chat Canvas, title of the native folder picker
            let title = tr!("Choose working directory");
            let Some(folder) = rfd::FileDialog::new().set_title(title).pick_folder() else {
                return;
            };
            let path = folder.to_string_lossy().into_owned();
            let _ = slint::invoke_from_event_loop(move || {
                crate::with_window(|app, window| {
                    instant(|s| s.directory = path.clone());
                    app.engine.borrow_mut().set_launch_directory(&path);
                    show_instant(app, window);
                    app.focus_composer();
                });
            });
        });
    if let Err(error) = spawned {
        eprintln!("clarp-slint: cannot open working directory picker: {error}");
    }
}

pub(super) fn instant_choose_provider(app: &Rc<App>, window: &AppWindow, index: i32) {
    let offered = presenter::providers(&*app.engine.borrow());
    let Some((backend, _)) = usize::try_from(index).ok().and_then(|i| offered.into_iter().nth(i)) else {
        return;
    };
    let same = instant(|s| {
        if s.backend == backend {
            return true;
        }
        s.backend = backend;
        s.model.clear();
        s.effort.clear();
        false
    });
    if same {
        return;
    }
    show_instant(app, window);
    crate::mention_view::sync_model_pill(app, window);
}

pub(super) fn instant_submit(app: &Rc<App>, window: &AppWindow, raw_text: &str) {
    let prompt = crate::mention_view::apply_mode_prefix(window, raw_text.trim());
    if prompt.trim().is_empty() {
        return;
    }
    if instant(|s| !s.open || s.submitting) {
        return;
    }
    let connected = app.engine.borrow().connected();
    if !connected {
        // i18n: Quick chat setup, error when the user requests a new chat while disconnected
        instant(|s| s.error = tr!("Connect a computer before starting a chat."));
        show_instant(app, window);
        return;
    }
    let (backend, model, effort, directory, persona) = instant(|s| {
        if s.backend.is_empty() {
            s.backend = presenter::default_backend_for(&*app.engine.borrow());
        }
        s.started_for_agent = by_agent::acts();
        s.pending_prompt = Some(Prompt { text: prompt.clone(), agents: s.started_for_agent || s.agents });
        s.error.clear();
        (
            s.backend.clone(),
            s.model.clone(),
            s.effort.clone(),
            s.directory.clone(),
            s.persona.clone(),
        )
    });
    app.engine.borrow_mut().clear_error();
    if !directory.is_empty() {
        app.engine.borrow_mut().set_launch_directory(&directory);
    }
    let started = {
        let mut engine = app.engine.borrow_mut();
        if !persona.is_empty() {
            engine.quick_start_contact(&persona, &backend, &model, &effort)
        } else if clarp_core::prefs::flag(engine.settings(), "anonymousagents") {
            engine.start_anonymous_agent(&backend, &model, &effort)
        } else {
            engine.start_available_contact(&backend, &model, &effort)
        }
    };
    if started {
        instant(|s| s.submitting = true);
    } else {
        instant_failed(app);
    }
    pump_now(app);
    show_instant(app, window);
}

/// No chat came of the start: what was written is still there to send again.
pub(super) fn instant_failed(app: &App) {
    let err = app.engine.borrow().error().to_owned();
    instant(|s| {
        s.submitting = false;
        s.pending_prompt = None;
        s.error = if err.is_empty() {
            // i18n: Quick chat setup, fallback error when session creation fails
            tr!("Couldn’t start the chat. Try again.")
        } else {
            err
        };
    });
}

pub(super) fn dispatch_pending_instant_prompt(app: &App, session: String, prompt: Prompt) {
    let server = app.engine.borrow().server_id().to_owned();
    let address = app.engine.borrow().base_url().to_owned();
    slint::Timer::single_shot(Duration::ZERO, move || {
        crate::with_window(|app, window| {
            {
                let engine = app.engine.borrow();
                if engine.server_id() != server || engine.base_url() != address {
                    return;
                }
            }
            let chat = Session::new(&session);
            let sent = by_agent::acting(prompt.agents, || {
                app.engine.borrow_mut().send_composer_with_mode(&chat, &chat, &prompt.text, false, None)
            });
            if sent {
                app.replace_draft(&Session::new(&session), "", None);
                let pane = app.active_id();
                app.scroll_after_send(&pane);
            }
            pump_now(app);
            crate::mention_view::sync_model_pill(app, window);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_agent_wrote_for_a_new_chat_is_its_own_until_nothing_is_left() {
        let agents = || instant(|s| s.agents);
        by_agent::acting(true, || instant_written("Plan the week"));
        instant_written("Plan the week, please");
        assert!(agents());
        instant_written("");
        instant_written("My own words");
        assert!(!agents());
        by_agent::acting(true, || instant_written("My own words, and more"));
        assert!(agents());
        instant_written("Not that");
        assert!(!agents());
    }
}
