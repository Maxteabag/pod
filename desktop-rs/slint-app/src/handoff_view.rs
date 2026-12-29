//! The live browser an agent handed over (`ui/browser_handoff.slint`): its
//! picture and the user's pointer and keys go over the Host that made it
//! (`clarp_net::rfb`). It opens from the chat's card and closes with the
//! handoff: when the user is done, or when it ends anywhere else.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use clarp_core::tr;
use clarp_net::rfb::{self, Ended, Input, Keys, Screen};
use clarp_presenter::artifacts as presenter;
use slint::platform::Key;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, SharedString};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::control::bindings::*;
use crate::{App, AppWindow, ArtifactBridge, BrowserHandoffBridge};

// i18n-screen: live browser

pub const OVERLAY: &str = "browser-handoff";

/// How far a wheel turns for one step in the browser, in logical pixels: a
/// notch of an ordinary wheel is 60.
const WHEEL_STEP: f32 = 60.0;

struct View {
    artifact: String,
    screen: Arc<Mutex<Screen>>,
    input: UnboundedSender<Input>,
    keys: Keys,
    buttons: u8,
    at: (u16, u16),
    wheel: (f32, f32),
}

/// Nothing stays pressed in a browser that is no longer looked at. With the
/// sender gone the task sends what is left, closes the socket and ends.
impl Drop for View {
    fn drop(&mut self) {
        self.let_go();
    }
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

/// While it is open every key is the browser's.
pub fn is_open(app: &App) -> bool {
    *app.overlay.borrow() == OVERLAY
}

/// Opens the browser of the card `id`, if it is still handed over.
pub fn open(app: &App, window: &AppWindow, id: &str) {
    let Some(card) = active_card(app, id) else { return };
    let bridge = window.global::<BrowserHandoffBridge>();
    bridge.set_title(card.title.into());
    bridge.set_reason(card.context.into());
    bridge.set_until(card.handoff_until);
    window.global::<ArtifactBridge>().set_now(presenter::clock_now());
    connect(app, window, id);
    crate::commands::open_overlay(app, window, OVERLAY);
}

fn active_card(app: &App, id: &str) -> Option<presenter::ArtifactCardVm> {
    let engine = app.engine.borrow();
    let row = engine.artifact_row(id)?;
    Some(presenter::project_artifact_card(&row, |_| false)).filter(|card| card.handoff_active)
}

fn connect(app: &App, window: &AppWindow, id: &str) {
    let bridge = window.global::<BrowserHandoffBridge>();
    bridge.set_shown(false);
    bridge.set_picture(Image::default());
    bridge.set_problem(SharedString::default());
    let door = app.engine.borrow().handoff_door(id);
    let Some(door) = door else {
        // i18n: live browser window, error: the computer the browser runs on is not connected
        bridge.set_problem(tr!("The agent's computer is not connected.").into());
        return;
    };
    let screen = Arc::new(Mutex::new(Screen::default()));
    let (input, inputs) = unbounded_channel();
    {
        let (screen, artifact) = (screen.clone(), id.to_owned());
        app.engine.borrow().runtime().spawn(async move {
            // One picture waits for the window at a time: the latest.
            let waiting = Arc::new(AtomicBool::new(false));
            let ended = match rfb::open(&door.base, &door.handoff_id, &door.token).await {
                Ok(socket) => {
                    rfb::watch(socket, inputs, &screen, || {
                        if !waiting.swap(true, Ordering::AcqRel) {
                            let (waiting, screen) = (waiting.clone(), screen.clone());
                            let _ = slint::invoke_from_event_loop(move || {
                                waiting.store(false, Ordering::Release);
                                draw(&screen);
                            });
                        }
                    })
                    .await
                }
                Err(why) => Ended::Lost(why),
            };
            let _ = slint::invoke_from_event_loop(move || over(&artifact, &screen, ended));
        });
    }
    let view = View {
        artifact: id.to_owned(),
        screen,
        input,
        keys: Keys::default(),
        buttons: 0,
        at: (0, 0),
        wheel: (0.0, 0.0),
    };
    VIEW.with_borrow_mut(|slot| *slot = Some(view));
}

/// The view that `screen` belongs to is still the one on show.
fn current(screen: &Arc<Mutex<Screen>>) -> bool {
    VIEW.with_borrow(|view| view.as_ref().is_some_and(|view| Arc::ptr_eq(&view.screen, screen)))
}

fn draw(screen: &Arc<Mutex<Screen>>) {
    let Some(window) = crate::window().filter(|_| current(screen)) else { return };
    let picture = {
        let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
        if screen.rgba.is_empty() {
            return;
        }
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&screen.rgba, screen.width as u32, screen.height as u32)
    };
    let bridge = window.global::<BrowserHandoffBridge>();
    bridge.set_picture(Image::from_rgba8(picture));
    bridge.set_shown(true);
}

fn over(artifact: &str, screen: &Arc<Mutex<Screen>>, ended: Ended) {
    if !current(screen) {
        return;
    }
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if active_card(&app, artifact).is_none() {
        crate::commands::close_overlay(&app, &window);
        return;
    }
    let why = match ended {
        Ended::Lost(why) => why,
        // i18n: live browser window, message: the computer closed the picture, usually because the agent has its browser back
        Ended::Closed => tr!("The browser was closed."),
    };
    window.global::<BrowserHandoffBridge>().set_problem(why.into());
}

/// Closes with the handoff, wherever it was ended.
pub fn refresh(app: &App, window: &AppWindow) {
    if !is_open(app) {
        return;
    }
    let artifact = VIEW.with_borrow(|view| view.as_ref().map(|view| view.artifact.clone()));
    if artifact.is_none_or(|id| active_card(app, &id).is_none()) {
        crate::commands::close_overlay(app, window);
    }
}

pub fn on_overlay_closed(window: &AppWindow, closed: &str) {
    if closed == OVERLAY {
        VIEW.with_borrow_mut(Option::take);
        // The picture may show what the user typed: it goes with the window.
        window.global::<BrowserHandoffBridge>().set_picture(Image::default());
        window.global::<BrowserHandoffBridge>().set_shown(false);
    }
}

impl View {
    fn moved(&mut self, across: f32, down: f32) {
        let spot = |part: f32, side: usize| (part * side as f32).min(side.saturating_sub(1) as f32).max(0.0) as u16;
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        self.at = (spot(across, screen.width), spot(down, screen.height));
    }

    fn point(&self, buttons: u8) {
        let _ = self.input.send(Input::Pointer { x: self.at.0, y: self.at.1, buttons });
    }

    fn button(&mut self, which: i32, down: bool) {
        let bit = 1 << which.clamp(0, 2);
        self.buttons = if down { self.buttons | bit } else { self.buttons & !bit };
        self.point(self.buttons);
    }

    /// Turns the wheel: `along` to the right and `up` in logical pixels.
    fn wheel(&mut self, along: f32, up: f32) {
        self.wheel = (self.wheel.0 + along, self.wheel.1 + up);
        for (turned, forth, back) in [(self.wheel.1, 3, 4), (self.wheel.0, 5, 6)] {
            let bit = 1 << if turned > 0.0 { forth } else { back };
            for _ in 0..(turned.abs() / WHEEL_STEP) as u32 {
                self.point(self.buttons | bit);
                self.point(self.buttons);
            }
        }
        self.wheel = (self.wheel.0 % WHEEL_STEP, self.wheel.1 % WHEEL_STEP);
    }

    fn typed(&mut self, text: &str, down: bool) {
        let input = if down { self.keys.pressed(text, special(text)) } else { self.keys.released(text) };
        if let Some(input) = input {
            let _ = self.input.send(input);
        }
    }

    fn let_go(&mut self) {
        for input in self.keys.all_released() {
            let _ = self.input.send(input);
        }
        if std::mem::take(&mut self.buttons) != 0 {
            self.point(0);
        }
    }
}

/// The X keysym of a key that is no character.
fn special(text: &str) -> Option<u32> {
    let mut characters = text.chars();
    let (key, None) = (characters.next()?, characters.next()) else { return None };
    const KEYS: [(Key, u32); 27] = [
        (Key::Backspace, 0xff08),
        (Key::Tab, 0xff09),
        // Shift is held already: it is Tab that goes back.
        (Key::Backtab, 0xff09),
        (Key::Return, 0xff0d),
        (Key::Escape, 0xff1b),
        (Key::Delete, 0xffff),
        (Key::Insert, 0xff63),
        (Key::Home, 0xff50),
        (Key::LeftArrow, 0xff51),
        (Key::UpArrow, 0xff52),
        (Key::RightArrow, 0xff53),
        (Key::DownArrow, 0xff54),
        (Key::PageUp, 0xff55),
        (Key::PageDown, 0xff56),
        (Key::End, 0xff57),
        (Key::Menu, 0xff67),
        (Key::Shift, 0xffe1),
        (Key::ShiftR, 0xffe2),
        (Key::Control, 0xffe3),
        (Key::ControlR, 0xffe4),
        (Key::CapsLock, 0xffe5),
        (Key::Alt, 0xffe9),
        (Key::AltGr, 0xfe03),
        (Key::Meta, 0xffeb),
        (Key::MetaR, 0xffec),
        (Key::F5, 0xffc2),
        (Key::F11, 0xffc8),
    ];
    KEYS.iter().find(|(named, _)| char::from(*named) == key).map(|(_, symbol)| *symbol)
}

fn with_view(act: impl FnOnce(&mut View)) {
    VIEW.with_borrow_mut(|view| {
        if let Some(view) = view {
            act(view);
        }
    });
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<BrowserHandoffBridge>();
    bridge.bind_pointer_moved(|across, down| {
        with_view(|view| {
            view.moved(across, down);
            view.point(view.buttons);
        });
    });
    bridge.bind_pointer_button(|across, down, which, pressed| {
        with_view(|view| {
            view.moved(across, down);
            view.button(which, pressed);
        });
    });
    bridge.bind_pointer_wheel(|across, down, along, up| {
        with_view(|view| {
            view.moved(across, down);
            view.wheel(along, up);
        });
    });
    bridge.bind_typed(|text, pressed| with_view(|view| view.typed(&text, pressed)));
    bridge.bind_let_go(|| with_view(View::let_go));
    bridge.bind_connect_again(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && let Some(id) = VIEW.with_borrow(|view| view.as_ref().map(|view| view.artifact.clone()))
        {
            connect(&app, &window, &id);
        }
    });
    bridge.bind_finish(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && let Some(id) = VIEW.with_borrow(|view| view.as_ref().map(|view| view.artifact.clone()))
        {
            app.engine.borrow_mut().end_handoff(&id, true);
            crate::commands::close_overlay(&app, &window);
            crate::pump();
        }
    });
    bridge.bind_leave(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::commands::close_overlay(&app, &window);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> (View, tokio::sync::mpsc::UnboundedReceiver<Input>) {
        let (input, inputs) = unbounded_channel();
        let screen = Screen { width: 200, height: 100, rgba: Vec::new() };
        let view = View {
            artifact: "a".into(),
            screen: Arc::new(Mutex::new(screen)),
            input,
            keys: Keys::default(),
            buttons: 0,
            at: (0, 0),
            wheel: (0.0, 0.0),
        };
        (view, inputs)
    }

    fn pointer(x: u16, y: u16, buttons: u8) -> Input {
        Input::Pointer { x, y, buttons }
    }

    #[test]
    fn a_click_a_drag_and_the_wheel_land_on_the_browser_s_own_pixels() {
        let (mut view, mut inputs) = view();
        view.moved(0.5, 0.25);
        view.button(0, true);
        view.moved(1.0, 1.0);
        view.point(view.buttons);
        view.button(0, false);
        // Half a notch waits for the other half.
        view.wheel(0.0, -30.0);
        view.wheel(0.0, -30.0);
        let sent: Vec<_> = std::iter::from_fn(|| inputs.try_recv().ok()).collect();
        assert_eq!(
            sent,
            [pointer(100, 25, 1), pointer(199, 99, 1), pointer(199, 99, 0), pointer(199, 99, 16), pointer(199, 99, 0)]
        );
    }

    #[test]
    fn keys_reach_the_browser_as_themselves_and_none_stays_down() {
        let (mut view, mut inputs) = view();
        let text = |key: Key| SharedString::from(key);
        view.typed(&text(Key::Shift), true);
        view.typed("A", true);
        view.typed(&text(Key::Escape), true);
        view.typed("a", false);
        drop(view);
        let mut sent: Vec<_> = std::iter::from_fn(|| inputs.try_recv().ok()).collect();
        let held = sent.split_off(4);
        let key = |down, symbol| Input::Key { down, symbol };
        assert_eq!(sent, [key(true, 0xffe1), key(true, 0x41), key(true, 0xff1b), key(false, 0x41)]);
        assert_eq!(held.len(), 2);
        assert!(held.contains(&key(false, 0xffe1)) && held.contains(&key(false, 0xff1b)));
    }
}
