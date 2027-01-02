//! System-wide quick-summon floating prompt overlay (`--quick-summon` or
//! `Alt+Space` / `Option+Space`): forwards to an already-running desktop
//! instance over its local Unix launch socket (or opens directly on cold
//! start), captures active OS window metadata and optional window screenshot,
//! and dispatches a prompt to the active agent, a recent agent, or a new
//! quick chat.


mod context;

#[cfg(test)]
mod tests;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::tr;
use clarp_engine::{Change, keeps_some};
use clarp_net::by_agent;
use clarp_presenter::quick_summon::{self as presenter, TargetEntry};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    App, AppWindow, QuickSummonBridge, QuickSummonTarget, commands, mention_view, model_sync,
    pump_now, with_window,
};

#[allow(unused_imports)]
pub use clarp_presenter::quick_summon::{
    CLI_FLAG, IPC_CONTEXT_FLAG, IPC_CONTEXT_PREFIX, NEW_CHAT_SESSION,
};
#[allow(unused_imports)]
pub use context::{
    ActiveWindow, CliOptions, SingleInstanceCommand, WindowGeometry, capture_active_window,
    decode_single_instance_args, decode_single_instance_wire, encode_single_instance_args,
    encode_single_instance_wire, format_prompt_with_context, parse_cli_args,
    parse_hyprland_activewindow, parse_macos_active_window, prepare_forward_args,
};
pub(crate) use context::screenshot_output_path;
use context::{capture_window_screenshot_blocking, restore_previous_window};

// i18n-screen: quick summon

/// Overlay name owned by this module in `AppWindow.overlay`.
pub const OVERLAY: &str = "quick-summon";

/// Duration the post-send confirmation toast stays visible.
const TOAST_DURATION: Duration = Duration::from_millis(2600);

// ---- Runtime state & Slint bridge ------------------------------------------

/// What was written in Quick Summon, until it is on its way.
#[derive(Clone, Debug, PartialEq)]
struct Unsent {
    /// As typed: what comes back when it could not be sent.
    prompt: String,
    /// As sent, with the window it was asked about.
    text: String,
    screenshot: Option<(PathBuf, String)>,
    /// An agent wrote it, or had the app send it.
    agents: bool,
}

impl Unsent {
    /// Whether it is on its way, with the picture that was attached for it.
    fn send_with(&self, app: &App, session: &str, attachment: &str) -> bool {
        by_agent::acting(self.agents, || {
            app.engine.borrow_mut().send_with_attachment(&Session::new(session), attachment, &self.text)
        })
    }

    /// Both in one prompt, `first` above.
    fn below(self, first: Self) -> Self {
        Self {
            prompt: clarp_presenter::mentions::add_below(&first.prompt, &self.prompt),
            screenshot: self.screenshot.or(first.screenshot),
            agents: self.agents || first.agents,
            ..self
        }
    }
}

/// Where the reader goes once it is sent.
#[derive(Clone)]
struct After {
    open_in_main: bool,
    restore_window: Option<ActiveWindow>,
}

#[derive(Clone, Debug, PartialEq)]
enum Wait {
    NewAgent,
    Upload { session: String, attachment: String },
}

struct Pending {
    wait: Wait,
    unsent: Unsent,
    after: After,
}

#[derive(Debug, PartialEq)]
enum Next {
    Wait,
    Created(String),
    SendUpload,
    GiveBack,
}

/// What has become of a prompt that waits. `launching`: a new agent may still
/// come. `upload`: how far its screenshot is, none once somebody removed it.
fn next(wait: &Wait, changes: &[Change], launching: bool, upload: Option<&str>) -> Next {
    match wait {
        // Any agent's settings change while this waits; only a new chat is ours.
        Wait::NewAgent => changes
            .iter()
            .find_map(|c| if let Change::ChatCreated(session) = c { Some(Next::Created(session.clone())) } else { None })
            .unwrap_or(if launching { Next::Wait } else { Next::GiveBack }),
        Wait::Upload { .. } => match upload {
            Some("ready") => Next::SendUpload,
            Some("uploading") => Next::Wait,
            _ => Next::GiveBack,
        },
    }
}

#[derive(Default)]
struct State {
    targets: Vec<TargetEntry>,
    target_index: usize,
    user_picked_target: bool,
    active_window: Option<ActiveWindow>,
    invoked_externally: bool,
    screenshot_path: Option<PathBuf>,
    screenshot_label: String,
    capturing_screenshot: bool,
    capture_generation: u64,
    pending: Vec<Pending>,
    /// One that could not be sent, back in the prompt when it next opens.
    unsent: Option<Unsent>,
    /// What an agent left in the prompt when it last wrote there.
    agents: String,
    /// What the prompt said before the agent's command that is carried out.
    before: Option<String>,
    focus_seq: i32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static TOAST_TIMER: slint::Timer = slint::Timer::default();
}

/// True while the Quick-Summon overlay is visible.
pub fn is_open(app: &App) -> bool {
    *app.overlay.borrow() == OVERLAY
}

/// An agent's command begins. Nobody says who types in the prompt, so what it
/// says after the command and did not say before is taken for the agent's.
pub(crate) fn agent_begins(window: &AppWindow) {
    let now = window.global::<QuickSummonBridge>().get_prompt();
    STATE.with(|cell| cell.borrow_mut().before = Some(now.into()));
}

/// The agent's command is done.
pub(crate) fn agent_is_done(window: &AppWindow) {
    let now = window.global::<QuickSummonBridge>().get_prompt();
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.before.take().is_some_and(|before| now != before) {
            state.agents = now.into();
        }
    });
}

fn sync_bridge(app: &App, window: &AppWindow) {
    let bridge = window.global::<QuickSummonBridge>();
    let connected = app.engine.borrow().connected();
    bridge.set_can_send(connected);

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.targets.is_empty() || state.target_index >= state.targets.len() {
            state.target_index = 0;
        }

        let rows: Vec<QuickSummonTarget> = state
            .targets
            .iter()
            .map(|t| QuickSummonTarget {
                session: t.session.clone().into(),
                name: t.name.clone().into(),
                detail: t.detail.clone().into(),
                is_new: t.is_new,
                busy: t.busy,
            })
            .collect();
        model_sync::sync_model_rc(&bridge.get_targets(), rows, |m| bridge.set_targets(m));
        bridge.set_target_index(state.target_index as i32);

        if let Some(selected) = state.targets.get(state.target_index) {
            bridge.set_target_name(selected.name.clone().into());
            bridge.set_target_is_new(selected.is_new);
            if !selected.is_new {
                bridge.set_launch_error("".into());
            }
        } else {
            // i18n: Quick chat, destination label for starting a conversation instead of continuing one
            bridge.set_target_name(tr!("New quick chat").into());
            bridge.set_target_is_new(true);
        }

        let win_label = state
            .active_window
            .as_ref()
            .map(ActiveWindow::summary)
            .unwrap_or_default();
        bridge.set_active_window_label(win_label.into());
        bridge.set_window_known(state.active_window.is_some());
        bridge.set_capturing_screenshot(state.capturing_screenshot);
        bridge.set_has_screenshot(state.screenshot_path.is_some());
        bridge.set_screenshot_label(state.screenshot_label.clone().into());
    });
}

fn bump_focus(window: &AppWindow) {
    let seq = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.focus_seq = state.focus_seq.wrapping_add(1);
        state.focus_seq
    });
    window.global::<QuickSummonBridge>().set_focus_seq(seq);
}

fn show_toast(window: &AppWindow, message: impl Into<String>) {
    let message = message.into();
    window.global::<QuickSummonBridge>().set_toast(message.into());
    TOAST_TIMER.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, TOAST_DURATION, || {
            if let Some(window) = crate::window() {
                window.global::<QuickSummonBridge>().set_toast("".into());
            }
        });
    });
}

/// Opens the Quick-Summon floating spotlight overlay.
pub fn open(
    app: &Rc<App>,
    window: &AppWindow,
    active_window: Option<ActiveWindow>,
    invoked_externally: bool,
) {
    if app.switcher.borrow().open {
        commands::close_switcher(app, window, None);
    }
    let active_window = active_window.filter(|w| w.is_available() && !w.is_self_window());
    let targets = {
        let engine = app.engine.borrow();
        let recent = engine.recent_sessions();
        presenter::build_targets(&*engine, &recent)
    };
    let prompt = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.targets = targets;
        state.target_index = 0;
        state.user_picked_target = false;
        state.active_window = active_window;
        state.invoked_externally = invoked_externally;
        let (prompt, screenshot, agents) =
            state.unsent.take().map(|u| (u.prompt, u.screenshot, u.agents)).unwrap_or_default();
        state.agents = if agents { prompt.clone() } else { String::new() };
        // Whoever opens it has not written what comes back with it.
        if let Some(before) = &mut state.before {
            prompt.clone_into(before);
        }
        let (path, label) = screenshot.unzip();
        state.screenshot_path = path;
        state.screenshot_label = label.unwrap_or_default();
        state.capturing_screenshot = false;
        state.capture_generation = state.capture_generation.wrapping_add(1);
        prompt
    });

    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_prompt_required(false);
    bridge.set_launch_error("".into());
    bridge.set_prompt(prompt.into());
    bridge.set_picker_open(false);
    bridge.set_include_window_context(true);
    bridge.set_status_note("".into());
    sync_bridge(app, window);
    commands::open_overlay(app, window, OVERLAY);
    bump_focus(window);
}

/// Dismisses the Quick-Summon overlay cleanly.
pub fn dismiss(app: &Rc<App>, window: &AppWindow) {
    let restore = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.capturing_screenshot = false;
        state.capture_generation = state.capture_generation.wrapping_add(1);
        let prev = state.active_window.take();
        let external = std::mem::take(&mut state.invoked_externally);
        external.then_some(prev).flatten()
    });
    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_picker_open(false);
    bridge.set_status_note("".into());
    if is_open(app) {
        commands::close_overlay(app, window);
    }
    if let Some(prev) = restore {
        restore_previous_window(&prev);
    }
}

fn step_target(app: &App, window: &AppWindow, delta: i32) {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.targets.is_empty() {
            return;
        }
        state.target_index = presenter::step_target_index(state.target_index, state.targets.len(), delta);
        state.user_picked_target = true;
    });
    sync_bridge(app, window);
    bump_focus(window);
}

fn choose_target(app: &App, window: &AppWindow, index: i32) {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if let Ok(idx) = usize::try_from(index)
            && idx < state.targets.len()
        {
            state.target_index = idx;
            state.user_picked_target = true;
        }
    });
    window.global::<QuickSummonBridge>().set_picker_open(false);
    sync_bridge(app, window);
    bump_focus(window);
}

fn start_screenshot_capture(app: &App, window: &AppWindow) {
    let (generation, active_window) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.capturing_screenshot {
            return (0, None);
        }
        state.capturing_screenshot = true;
        state.capture_generation = state.capture_generation.wrapping_add(1);
        (state.capture_generation, state.active_window.clone())
    });
    if generation == 0 {
        return;
    }
    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_prompt_required(false);
    bridge.set_launch_error("".into());
    bridge.set_status_note("".into());
    sync_bridge(app, window);

    std::thread::spawn(move || {
        let of_window = active_window.is_some();
        let result = capture_window_screenshot_blocking(active_window);
        let _ = slint::invoke_from_event_loop(move || {
            with_window(|app, window| {
                let stale = STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    if state.capture_generation != generation {
                        return true;
                    }
                    state.capturing_screenshot = false;
                    match &result {
                        Ok(shot) => {
                            state.screenshot_path = Some(shot.path.clone());
                            state.screenshot_label = shot.label(of_window);
                        }
                        Err(_) => {
                            state.screenshot_path = None;
                            state.screenshot_label.clear();
                        }
                    }
                    false
                });
                if stale {
                    if let Ok(shot) = result {
                        let _ = std::fs::remove_file(shot.path);
                    }
                    return;
                }
                if let Err(message) = result {
                    window
                        .global::<QuickSummonBridge>()
                        .set_status_note(message.into());
                }
                sync_bridge(app, window);
                bump_focus(window);
            });
        });
    });
}

fn remove_screenshot(app: &App, window: &AppWindow) {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.screenshot_path = None;
        state.screenshot_label.clear();
        state.capturing_screenshot = false;
        state.capture_generation = state.capture_generation.wrapping_add(1);
    });
    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_prompt_required(false);
    bridge.set_launch_error("".into());
    bridge.set_status_note("".into());
    sync_bridge(app, window);
    bump_focus(window);
}

fn complete_dispatch_ui(
    app: &Rc<App>,
    window: &AppWindow,
    session: &str,
    after: After,
) {
    if after.open_in_main {
        if window.get_surface() != "chats" {
            window.set_surface("chats".into());
        }
        app.engine.borrow_mut().select(&Session::new(session));
        crate::app::events::pump_opened(app, session);
        app.focus_composer();
    } else {
        // i18n: Quick chat confirmation toast after sending a prompt in the background; {} is the agent's name
        show_toast(window, tr!("Sent to {}", app.engine.borrow().chat_name(session)));
        if let Some(prev) = after.restore_window {
            restore_previous_window(&prev);
        }
    }
}

fn submit(app: &Rc<App>, window: &AppWindow, force_open_in_main: bool) {
    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_prompt_required(false);
    bridge.set_launch_error("".into());
    if !app.engine.borrow().connected() {
        // i18n: Quick chat inline warning when no computer is connected
        bridge.set_status_note(tr!("Connect to a computer before sending").into());
        return;
    }

    let raw_prompt = bridge.get_prompt().to_string();
    let include_ctx = bridge.get_include_window_context();
    let open_in_main = force_open_in_main || bridge.get_open_in_main();

    let (target, active_window, screenshot, invoked_externally, agents) = STATE.with(|cell| {
        let state = cell.borrow();
        (
            state.targets.get(state.target_index).cloned(),
            state.active_window.clone(),
            state.screenshot_path.clone().map(|path| (path, state.screenshot_label.clone())),
            state.invoked_externally,
            by_agent::acts() || keeps_some(&state.agents, &raw_prompt),
        )
    });

    if raw_prompt.trim().is_empty() && screenshot.is_none() {
        bridge.set_status_note("".into());
        // A capture already in progress will either attach the image or report its own error.
        bridge.set_prompt_required(!bridge.get_capturing_screenshot());
        return;
    }

    let final_text = format_prompt_with_context(&raw_prompt, active_window.as_ref(), include_ctx);
    let restore_window = if invoked_externally && !open_in_main {
        active_window.clone()
    } else {
        None
    };
    let unsent = Unsent { prompt: raw_prompt.clone(), text: final_text, screenshot, agents };
    let after = After { open_in_main, restore_window };

    // Determine target session: explicit @agent mention in prompt overrides default pill.
    let target_session = target
        .as_ref()
        .map(|t| t.session.clone())
        .unwrap_or_else(|| NEW_CHAT_SESSION.to_owned());

    let mention_target = if target_session != NEW_CHAT_SESSION {
        let candidates = mention_view::candidates(&app.engine.borrow());
        mention_view::route(&candidates, &target_session, &raw_prompt)
    } else {
        None
    };

    let effective_session = mention_target
        .as_ref()
        .map(|c| c.session.clone())
        .unwrap_or(target_session);

    // A refused launch leaves the prompt and its attachment available for retry.
    if effective_session == NEW_CHAT_SESSION {
        let backend = presenter::resolve_default_backend(&*app.engine.borrow());
        let started = app.engine.borrow_mut().start_anonymous_agent(&backend, "", "");
        if !started {
            let reason = {
                let engine = app.engine.borrow();
                if !engine.starting_contact().is_empty() {
                    // i18n: Quick chat, another chat is still starting
                    tr!("Another chat is starting. Try again shortly.")
                } else if engine.error().is_empty() {
                    // i18n: Quick chat, a new chat could not be started immediately
                    tr!("No provider available for a new chat")
                } else {
                    engine.error().to_owned()
                }
            };
            bridge.set_status_note("".into());
            bridge.set_launch_error(reason.into());
            pump_now(app);
            return;
        }
    }

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.screenshot_path = None;
        state.screenshot_label.clear();
        state.capturing_screenshot = false;
        state.invoked_externally = false;
        state.agents.clear();
    });
    bridge.set_prompt("".into());
    bridge.set_picker_open(false);
    bridge.set_status_note("".into());

    if effective_session == NEW_CHAT_SESSION {
        STATE.with(|cell| cell.borrow_mut().pending.push(Pending { wait: Wait::NewAgent, unsent, after }));
        if is_open(app) {
            commands::close_overlay(app, window);
        }
        // i18n: Quick chat toast while a new quick chat is being created
        show_toast(window, tr!("Starting new chat…"));
        pump_now(app);
        return;
    }

    if is_open(app) {
        commands::close_overlay(app, window);
    }
    dispatch_to_existing_session(app, window, &effective_session, unsent, after);
}

fn dispatch_to_existing_session(app: &Rc<App>, window: &AppWindow, session: &str, unsent: Unsent, after: After) {
    let Some((path, _)) = &unsent.screenshot else {
        by_agent::acting(unsent.agents, || app.engine.borrow_mut().send_to(&Session::new(session), &unsent.text, false));
        pump_now(app);
        complete_dispatch_ui(app, window, session, after);
        return;
    };
    // The screenshot goes through the chat's composer, which may hold a draft
    // and files of its own: those stay.
    let attached = by_agent::acting(unsent.agents, || app.engine.borrow_mut().attach_file(&Session::new(session), path));
    let Some(attachment) = attached else {
        give_back(app, window, unsent);
        return;
    };
    if unsent.send_with(app, session, &attachment) {
        pump_now(app);
        complete_dispatch_ui(app, window, session, after);
        return;
    }
    let wait = Wait::Upload { session: session.to_owned(), attachment };
    STATE.with(|cell| cell.borrow_mut().pending.push(Pending { wait, unsent, after }));
    // i18n: Quick chat toast while a window screenshot is uploading to a remote computer
    show_toast(window, tr!("Uploading screenshot…"));
    pump_now(app);
}

/// Keeps a prompt that could not be sent for the next time Quick Summon opens.
fn give_back(app: &Rc<App>, window: &AppWindow, unsent: Unsent) {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.unsent = Some(match state.unsent.take() {
            Some(first) => unsent.below(first),
            None => unsent,
        });
    });
    if app.engine.borrow().error().is_empty() {
        // i18n: the selected chat has no verified connection for dictation
        app.engine.borrow_mut().report_error(&tr!("Could not send. Check the connection and try again."));
    }
    let reason = app.engine.borrow().error().to_owned();
    show_toast(window, reason);
    pump_now(app);
}

/// Follows engine changes for live target refresh, new-chat creation, and screenshot uploads.
pub fn refresh(app: &Rc<App>, window: &AppWindow, changes: &[Change]) {
    // 1. Refresh target list while Quick-Summon is open (important on cold start).
    if is_open(app)
        && changes.iter().any(|c| {
            matches!(
                c,
                Change::Roster | Change::Selection | Change::Connection
            )
        })
    {
        let new_targets = {
            let engine = app.engine.borrow();
            let recent = engine.recent_sessions();
            presenter::build_targets(&*engine, &recent)
        };
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let prev_session = state
                .targets
                .get(state.target_index)
                .map(|t| t.session.clone());
            state.targets = new_targets;
            state.target_index = presenter::reconcile_target_index(
                &state.targets,
                state.user_picked_target,
                prev_session.as_deref(),
            );
        });
        sync_bridge(app, window);
    }

    // 2. Drive what waits for a new quick chat or a screenshot upload. Taken
    // out first: sending refreshes again, and must not find it twice.
    for pending in STATE.with(|cell| std::mem::take(&mut cell.borrow_mut().pending)) {
        let (launching, upload) = {
            let engine = app.engine.borrow();
            let upload = match &pending.wait {
                Wait::Upload { session, attachment } => engine
                    .attachments(&Session::new(session))
                    .into_iter()
                    .find(|a| a["id"] == attachment.as_str())
                    .and_then(|a| a["status"].as_str().map(str::to_owned)),
                Wait::NewAgent => None,
            };
            (engine.launching(), upload)
        };
        let step = next(&pending.wait, changes, launching, upload.as_deref());
        let Pending { wait, unsent, after } = pending;
        match (step, wait) {
            (Next::Wait, wait) => STATE.with(|cell| cell.borrow_mut().pending.push(Pending { wait, unsent, after })),
            (Next::Created(session), _) => dispatch_to_existing_session(app, window, &session, unsent, after),
            (Next::SendUpload, Wait::Upload { session, attachment }) => {
                if unsent.send_with(app, &session, &attachment) {
                    pump_now(app);
                    complete_dispatch_ui(app, window, &session, after);
                } else {
                    give_back(app, window, unsent);
                }
            }
            (_, wait) => {
                if let Wait::Upload { session, attachment } = wait {
                    // It comes back with the prompt.
                    app.engine.borrow_mut().remove_attachment(&Session::new(&session), &attachment);
                }
                give_back(app, window, unsent);
            }
        }
    }
}

/// Intercepts `Alt+Space` / `Opt+Space` to toggle Quick-Summon and ensures
/// `Escape` / `Tab` / `Shift+Tab` stay scoped to Quick-Summon while open.
pub fn intercept_shortcut(
    text: &str,
    control: bool,
    alt: bool,
    shift: bool,
    meta: bool,
    repeat: bool,
) -> bool {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return false;
    };
    let is_space = text == " " || text == "\u{a0}";
    if !repeat && alt && !control && !shift && !meta && is_space {
        if is_open(&app) {
            dismiss(&app, &window);
            return true;
        }
        if app.overlay.borrow().is_empty() && !app.switcher.borrow().open {
            open(&app, &window, capture_active_window(), false);
            return true;
        }
        return false;
    }

    if !is_open(&app) {
        return false;
    }

    let escape_key = slint::SharedString::from(slint::platform::Key::Escape);
    if text == escape_key.as_str() {
        dismiss(&app, &window);
        return true;
    }

    let tab_key = slint::SharedString::from(slint::platform::Key::Tab);
    let backtab_key = slint::SharedString::from(slint::platform::Key::Backtab);
    if !control && !alt && !meta {
        if text == tab_key.as_str() {
            step_target(&app, &window, if shift { -1 } else { 1 });
            return true;
        }
        if text == backtab_key.as_str() {
            step_target(&app, &window, -1);
            return true;
        }
    }

    false
}

/// Wires the `QuickSummonBridge` Slint global callbacks to Rust handlers.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<QuickSummonBridge>();
    bridge.set_targets(ModelRc::new(VecModel::<QuickSummonTarget>::default()));

    bridge.bind_submit(|force_open| {
        with_window(|app, window| submit(app, window, force_open));
    });
    bridge.bind_dismiss(|| {
        with_window(dismiss);
    });
    bridge.bind_step_target(|delta| {
        with_window(|app, window| step_target(app, window, delta));
    });
    bridge.bind_choose_target(|index| {
        with_window(|app, window| choose_target(app, window, index));
    });
    bridge.bind_toggle_window_context(|| {
        with_window(|_, window| {
            let bridge = window.global::<QuickSummonBridge>();
            bridge.set_include_window_context(!bridge.get_include_window_context());
            bump_focus(window);
        });
    });
    bridge.bind_capture_screenshot(|| {
        with_window(|app, window| start_screenshot_capture(app, window));
    });
    bridge.bind_remove_screenshot(|| {
        with_window(|app, window| remove_screenshot(app, window));
    });
    bridge.bind_toggle_open_in_main(|| {
        with_window(|_, window| {
            let bridge = window.global::<QuickSummonBridge>();
            bridge.set_open_in_main(!bridge.get_open_in_main());
            bump_focus(window);
        });
    });
}

