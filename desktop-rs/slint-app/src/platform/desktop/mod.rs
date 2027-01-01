//! What the window offers the desktop (the Qt app's `DesktopServices`): a
//! tray icon with Show, Mute voice replies and Quit; notifications (with
//! the agent's portrait, one per chat, and Open, Mark read and a
//! question's answers as buttons); and desktop presence (someone is at
//! this window, so the Host may pause phone alerts; `clarp_core::presence`).
//! The tray is a StatusNotifierItem; without a tray host there is no tray
//! and, as in the Qt and C++ clients, no notifications. macOS has no tray
//! (Show and Quit are the Dock's), notifies through Notification Center,
//! and takes presence from the window alone (there is no logind).
//!
//! For checks: `CLARP_TEST_NOTIFY_LOG` records notifications (and their
//! closing) in a file instead of sending them, `CLARP_TEST_FOREGROUND=1` treats the
//! headless window as the one in front, and `CLARP_TEST_LOGIN=unlocked`
//! (or `locked`) stands in for the login session logind would report.


mod caret;
mod drop;
#[cfg(feature = "e2e")]
pub(crate) use drop::dropped;
mod login;
mod notifications;
mod scale;
mod shown;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::sync::atomic::Ordering;
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::runtime;

/// What the tray asks the window to do.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Action {
    Show,
    Mute(bool),
    Quit,
}

#[cfg(target_os = "linux")]
struct ClarpTray {
    muted: bool,
    icons: Vec<ksni::Icon>,
    act: Arc<dyn Fn(Action) + Send + Sync>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for ClarpTray {
    fn id(&self) -> String {
        "clarp-desktop".into()
    }
    fn title(&self) -> String {
        "Pod".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Pod".into(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        (self.act)(Action::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
        vec![
            // i18n: tray icon menu: bring the Clarp window forward
            StandardItem { label: clarp_core::tr!("Show Pod"), activate: Box::new(|tray: &mut Self| (tray.act)(Action::Show)), ..Default::default() }.into(),
            CheckmarkItem {
                // i18n: tray icon menu, check item: stop reading agents' replies aloud
                label: clarp_core::tr!("Mute voice replies"),
                checked: self.muted,
                activate: Box::new(|tray: &mut Self| {
                    tray.muted = !tray.muted;
                    (tray.act)(Action::Mute(tray.muted));
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            // i18n: tray icon menu: quit Clarp (imperative verb)
            StandardItem { label: clarp_core::tr!("verb" => "Quit"), activate: Box::new(|tray: &mut Self| (tray.act)(Action::Quit)), ..Default::default() }.into(),
        ]
    }
}

#[cfg(target_os = "linux")]
type TrayHandle = ksni::Handle<ClarpTray>;
/// No tray outside Linux.
#[cfg(not(target_os = "linux"))]
type TrayHandle = std::convert::Infallible;

struct Services {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    tray: Option<TrayHandle>,
    presence: clarp_core::presence::Presence,
    instance: String,
    clock: Instant,
    inputs: (bool, bool),
    foreground: bool,
    /// The winit window has the keyboard (always false headless).
    focused: bool,
}

thread_local! {
    static SERVICES: RefCell<Option<Services>> = const { RefCell::new(None) };
    /// Tracks winit's `WindowEvent::Focused` from startup before `start_now()`
    /// initializes `SERVICES` 1 s later, so initial focus is never dropped.
    static FOCUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// One-shot timer trimming decoded caches after the window stays unfocused
    /// (covers Wayland workspace switches where `WindowEvent::Occluded` is not sent).
    static UNFOCUSED_TRIM_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Delay after losing focus before trimming caches while idle on compositors
/// that do not emit `WindowEvent::Occluded`.
const UNFOCUSED_TRIM_DELAY: Duration = Duration::from_secs(30);

fn cancel_unfocused_trim() {
    UNFOCUSED_TRIM_TIMER.with(|slot| {
        slot.borrow_mut().take();
    });
}

fn schedule_unfocused_trim() {
    UNFOCUSED_TRIM_TIMER.with(|slot| {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, UNFOCUSED_TRIM_DELAY, || {
            if !is_focused() {
                crate::trim_memory_if_needed();
            }
        });
        *slot.borrow_mut() = Some(timer);
    });
}

#[cfg(feature = "e2e")]
pub(crate) fn headless_focus(focused: bool) {
    // As for the window system's own event (`watch_window`).
    crate::control::soon();
    FOCUSED.with(|f| f.set(focused));
    crate::headless::set_active(focused);
    crate::motion::on_focus_changed(focused);
}

/// Whether the desktop window currently has keyboard focus.
pub fn is_focused() -> bool {
    FOCUSED.with(std::cell::Cell::get)
}

#[cfg(target_os = "linux")]
const ICON: &[u8] = include_bytes!("../../../../assets/icon.png");

fn later(act: impl FnOnce() + Send + 'static) {
    if let Err(error) = slint::invoke_from_event_loop(act) {
        eprintln!("clarp-slint desktop: dropped an event: {error}");
    }
}

/// Starts the tray and presence a second after launch (not needed for the
/// first frame); the window's events are watched at once (scale).
pub fn start() {
    watch_window();
    runtime::after(Duration::from_secs(1), || later(start_now));
}


#[allow(unused_imports)]
pub use notifications::{ANSWER, CHOICE, DECLINE, FAILURE, Note, RINGING, act_on, action_invoked, close_read, close_ring, close_teammate, notify, resume_notification_clicks, test_daemon, window_focused};
#[allow(unused_imports)]
pub use scale::{last_pointer_pos, mark_xwayland, set_ui_scale, sync_monitor_scale};
#[allow(unused_imports)]
pub(crate) use scale::{monitor_scale_changed, rescale};
pub use shown::frames_withheld;
#[allow(unused_imports)]
pub(crate) use shown::set_shown;

use login::{LoginState, watch_login_session};
use scale::{CTRL_HELD, LAST_POINTER_POS, USING_XWAYLAND, effective_monitor_scale};
#[cfg(test)]
use scale::{parse_force_zero_scaling, resolve_hyprland_xwayland_scale};

fn start_now() {
    let muted = crate::app().is_some_and(|app| app.engine.borrow().muted());
    let focused = FOCUSED.with(std::cell::Cell::get);
    SERVICES.with(|slot| {
        *slot.borrow_mut() = Some(Services {
            tray: None,
            presence: clarp_core::presence::Presence::default(),
            instance: uuid::Uuid::new_v4().to_string(),
            clock: Instant::now(),
            inputs: (false, false),
            foreground: false,
            focused,
        })
    });
    presence_tick();
    runtime::handle().spawn(watch_login_session());
    start_tray(muted);
}

#[cfg(not(target_os = "linux"))]
fn start_tray(_muted: bool) {
    eprintln!("clarp-slint: no system tray on this platform; use the window controls");
}

#[cfg(target_os = "linux")]
fn start_tray(muted: bool) {
    let act: Arc<dyn Fn(Action) + Send + Sync> = Arc::new(|action| later(move || perform(action)));
    let icons = [22, 48].iter().filter_map(|&side| clarp_core::media::argb_icon(ICON, side)).map(|(width, height, data)| ksni::Icon { width, height, data }).collect();
    let tray = ClarpTray { muted, icons, act };
    runtime::handle().spawn(async move {
        use ksni::TrayMethods;
        match tray.spawn().await {
            Ok(handle) => later(move || SERVICES.with(|slot| {
                if let Some(services) = slot.borrow_mut().as_mut() {
                    services.tray = Some(handle);
                }
            })),
            // No tray host (or no session bus): no tray, as in the C++ client.
            Err(error) => eprintln!("clarp-slint: no system tray: {error}"),
        }
    });
}

/// Input and focus from the window system (winit), for presence.
fn watch_window() {
    use slint::winit_030::{WinitWindowAccessor, winit::event::WindowEvent, EventResult};
    let Some(window) = crate::window() else { return };
    use slint::ComponentHandle;
    if let Some(focused) = window.window().with_winit_window(|native| native.has_focus()) {
        FOCUSED.with(|state| state.set(focused));
    }
    let mut caret = caret::Caret::default();
    window.window().on_winit_window_event(move |native, event| {
        if matches!(event, WindowEvent::RedrawRequested) {
            super::diagnostics::awake();
            crate::perf::redraw_started();
        } else {
            super::diagnostics::active();
            crate::control::soon();
        }
        caret.observe(native, event);
        drop::observe(event);
        match event {
            // The monitor changed: keep the reader's scale on top of it.
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let monitor = effective_monitor_scale(*scale_factor as f32);
                if let Err(error) = slint::invoke_from_event_loop(move || {
                    monitor_scale_changed(monitor);
                    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
                        crate::artifact_panel::sync_webview(&app, &window);
                    }
                }) {
                    eprintln!("clarp-slint: dropped a scale change: {error}");
                }
            }
            WindowEvent::Moved(_) => {
                if USING_XWAYLAND.load(Ordering::Relaxed) {
                    later(sync_monitor_scale);
                }
            }
            WindowEvent::Resized(_) => {
                later(|| {
                    sync_monitor_scale();
                    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
                        crate::artifact_panel::sync_webview(&app, &window);
                    }
                });
            }
            // A frame: Slint draws it as soon as this returns; the first
            // thing the loop runs after it ends the frame's clock.
            WindowEvent::RedrawRequested => {
                // The dashcam keeps what this frame shows: Slint settles the
                // lists and their change handlers (as it would first thing
                // in the draw) and the draw shows exactly that.
                // Without a frame to draw into, there is nothing to settle.
                if let Some(window) = crate::window()
                    && shown::frame_due(&window)
                {
                    let inner = i_slint_core::window::WindowInner::from_pub(window.window());
                    i_slint_core::properties::evaluate_no_tracking(|| inner.ensure_tree_instantiated());
                    crate::scroll_journal::frame_drawn();
                }
                let finish_palette = crate::view::finish_palette_frame();
                if let Err(error) = slint::invoke_from_event_loop(move || {
                    crate::perf::redraw_finished();
                    finish_palette();
                    if let Some(window) = crate::window() {
                        shown::frame_done(&window);
                    }
                }) {
                    eprintln!("clarp-slint: dropped a frame's clock: {error}");
                }
            }
            WindowEvent::Focused(focused) => {
                if *focused {
                    later(|| {
                        if let Some(window) = crate::window() {
                            crate::opacity::native(&window);
                        }
                    });
                }
                let focused = *focused;
                FOCUSED.with(|f| f.set(focused));
                if !focused {
                    crate::find_view::released();
                    CTRL_HELD.with(|c| c.set(false));
                }
                SERVICES.with(|slot| {
                    if let Some(services) = slot.borrow_mut().as_mut() {
                        services.focused = focused;
                    }
                });
                later(move || {
                    if !focused
                        && let Some(window) = crate::window()
                    {
                        window.global::<crate::Look>().set_ctrl_held(false);
                        super::keyboard::release_all_modifiers(window.window());
                    }
                    if focused {
                        cancel_unfocused_trim();
                        crate::note_window_active();
                    } else {
                        schedule_unfocused_trim();
                    }
                    crate::motion::on_focus_changed(focused);
                    crate::control::wake();
                    presence_sync();
                });
                // After Slint has handed the focus back to what had it.
                if focused {
                    later(sync_monitor_scale);
                    later(regain_keyboard);
                    // A Host out of reach is asked again at once.
                    later(|| {
                        if let Some(app) = crate::app() {
                            crate::host_down_view::window_focused(&app);
                            crate::app::events::check_visible_read();
                        }
                    });
                }
            }
            // Covered or minimised (X11; on Wayland the compositor stops
            // asking for frames instead): the chats stop animating and caches trim.
            WindowEvent::Occluded(occluded) => {
                let occluded = *occluded;
                later(move || shown::covered(occluded));
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let state = modifiers.state();
                let mods = super::keyboard::Modifiers::from_window_system(state.control_key(), state.alt_key(), state.shift_key(), state.super_key());
                CTRL_HELD.with(|c| c.set(mods.shortcut_control()));
                super::keyboard::reported(mods);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                use slint::winit_030::winit::keyboard::{Key, NamedKey};
                if !event.state.is_pressed() {
                    crate::find_view::selection_changed();
                }
                if matches!(event.logical_key, Key::Named(NamedKey::Control | NamedKey::Shift | NamedKey::Alt | NamedKey::AltGraph | NamedKey::Super)) {
                    super::keyboard::modifier_key_seen();
                } else if event.state.is_pressed() {
                    // Before Slint delivers it: a key to nobody runs nothing.
                    regain_keyboard();
                }
                note_input();
            }
            WindowEvent::CursorMoved { position, .. } => {
                LAST_POINTER_POS.with(|p| p.set((position.x, position.y)));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                use slint::winit_030::winit::event::MouseScrollDelta;
                note_input();
                if CTRL_HELD.with(|c| c.get()) {
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => f64::from(*y),
                        MouseScrollDelta::PixelDelta(pos) => pos.y,
                    };
                    if dy.abs() > 0.01 {
                        let (px, py) = LAST_POINTER_POS.with(|p| p.get());
                        if let Some(window) = crate::window()
                            && crate::artifact_panel::pointer_in_panel(&window, px, py)
                        {
                            let step = if dy > 0.0 { 1 } else { -1 };
                            later(move || {
                                if let Some(window) = crate::window() {
                                    crate::artifact_panel::step_zoom(&window, step);
                                }
                            });
                            return EventResult::PreventDefault;
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if state.is_pressed() {
                    let (x, y) = scale::last_pointer_pos();
                    let scale = native.scale_factor();
                    let position = slint::LogicalPosition::new(x as f32 / scale, y as f32 / scale);
                    pane_press(position, *button == slint::winit_030::winit::event::MouseButton::Left);
                } else if *button == slint::winit_030::winit::event::MouseButton::Left {
                    crate::find_view::released();
                } else {
                    // A middle-button paste can move focus into the composer.
                    crate::find_view::selection_changed();
                }
                note_input();
                // On Linux X11/XWayland, clicking back onto Slint after clicking
                // inside an embedded GTK WebView child window does not always
                // move X11 keyboard focus back to the parent winit window.
                if state.is_pressed() && crate::panel_webview::is_alive() {
                    later(|| {
                        if let Some(window) = crate::window() {
                            crate::panel_webview::reclaim_host_focus(&window);
                        }
                    });
                }
            }
            WindowEvent::Touch(touch) => {
                use slint::winit_030::winit::event::TouchPhase;
                match touch.phase {
                    TouchPhase::Started => {
                        let scale = native.scale_factor();
                        pane_press(slint::LogicalPosition::new(touch.location.x as f32 / scale, touch.location.y as f32 / scale), true);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => crate::find_view::released(),
                    TouchPhase::Moved => {}
                }
                note_input();
            }
            _ => {}
        }
        EventResult::Propagate
    });
}

/// Observe the press before the child handles it. Never consume it.
pub(crate) fn pane_press(position: slint::LogicalPosition, primary: bool) {
    use slint::Model;
    let Some(window) = crate::window() else { return };
    crate::find_view::pressed(&window, position, primary);
    if primary && window.get_splits().row_count() > 0 {
        window.set_pane_press(window.get_pane_press().wrapping_add(1));
    }
}

fn regain_keyboard() {
    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
        crate::commands::regain_keyboard(&app, &window);
    }
}

/// Someone used the window (a key, a click): they are here.
pub fn note_input() {
    let reports = SERVICES.with(|slot| {
        let mut slot = slot.borrow_mut();
        let services = slot.as_mut()?;
        if !services.foreground {
            return None;
        }
        let now = services.clock.elapsed().as_millis() as i64;
        Some(services.presence.note_interaction(now))
    });
    if let Some(reports) = reports.filter(|r| !r.is_empty()) {
        apply(reports);
    }
}

fn apply(reports: Vec<clarp_core::presence::Report>) {
    use clarp_core::presence::Report;
    let Some(app) = crate::app() else { return };
    let instance = SERVICES.with(|slot| slot.borrow().as_ref().map(|s| s.instance.clone())).unwrap_or_default();
    let engine = app.engine.borrow();
    for report in reports {
        match report {
            Report::Presence { sequence, active } => engine.report_desktop_presence(&instance, sequence, active),
            Report::Activity { sequence, foreground, input_age_ms } => engine.report_application_activity(&instance, sequence, foreground, input_age_ms),
        }
    }
}

/// Refreshes desktop presence and returns whether the window is actively
/// in front or holding an active presence lease (which needs 1 s cadence).
fn presence_sync() -> Option<bool> {
    let inputs = crate::app().map(|app| app.engine.borrow().presence_inputs()).unwrap_or((false, false));
    #[cfg(any(debug_assertions, feature = "e2e"))]
    let test_foreground = std::env::var_os("CLARP_TEST_FOREGROUND").is_some();
    #[cfg(not(any(debug_assertions, feature = "e2e")))]
    let test_foreground = false;
    let result = SERVICES.with(|slot| {
        let mut slot = slot.borrow_mut();
        let services = slot.as_mut()?;
        let now = services.clock.elapsed().as_millis() as i64;
        let foreground = services.focused || test_foreground;
        let mut reports = Vec::new();
        if inputs.0 != services.inputs.0 {
            reports.extend(services.presence.set_enabled(inputs.0, now));
        }
        if inputs.1 != services.inputs.1 {
            reports.extend(services.presence.set_connected(inputs.1, now));
        }
        services.inputs = inputs;
        if foreground != services.foreground {
            services.foreground = foreground;
            reports.extend(services.presence.set_foreground(foreground, now));
        }
        reports.extend(services.presence.refresh(now));
        let fast = foreground || services.presence.active();
        Some((reports, fast))
    });
    let (reports, fast) = result?;
    if !reports.is_empty() {
        apply(reports);
    }
    Some(fast)
}

/// Checks presence at 1 s while focused/active (for timely lease renewal and
/// input-window expiry) and backs off to 5 s when unfocused and inactive;
/// focus changes trigger an immediate sync via `WindowEvent::Focused`.
fn presence_tick() {
    let Some(fast) = presence_sync() else { return };
    let delay = if fast { Duration::from_secs(1) } else { Duration::from_secs(5) };
    runtime::after(delay, || later(presence_tick));
}

fn login_state(state: LoginState) {
    let woke = matches!(state, LoginState::Sleeping(false));
    let reports = SERVICES.with(|slot| {
        let mut slot = slot.borrow_mut();
        let services = slot.as_mut()?;
        let now = services.clock.elapsed().as_millis() as i64;
        Some(match state {
            LoginState::Session { available, unlocked } => services.presence.set_session_state(available, unlocked, now),
            LoginState::Sleeping(sleeping) => services.presence.prepare_for_sleep(sleeping, now),
        })
    });
    if let Some(reports) = reports {
        apply(reports);
    }
    if woke && let Some(app) = crate::app() {
        app.engine.borrow_mut().wake_from_sleep();
        if let Some(window) = crate::window() {
            crate::org_view::listen_again(&app, &window, true);
        }
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn perform(action: Action) {
    use crate::control::registry::{DesktopCommand,DesktopCommandRegistry};
    let (cmd, params) = match action {
        Action::Show => (DesktopCommand::Focus, serde_json::Value::Null),
        Action::Mute(muted) => (DesktopCommand::TrayMute, serde_json::json!({"muted":muted})),
        Action::Quit => (DesktopCommand::Quit, serde_json::Value::Null),
    };
    if let Err(error) = DesktopCommandRegistry::tray(cmd, params) {
        eprintln!("Tray action failed: {error}");
    } else if let Some(app) = crate::app() {
        crate::pump_now(&app);
    }
}

/// The tray's Mute item follows mute set anywhere else.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub fn muted_changed(muted: bool) {
    #[cfg(target_os = "linux")]
    SERVICES.with(|slot| {
        if let Some(tray) = slot.borrow().as_ref().and_then(|s| s.tray.clone()) {
            runtime::handle().spawn(async move {
                tray.update(|tray| tray.muted = muted).await;
            });
        }
    });
}

