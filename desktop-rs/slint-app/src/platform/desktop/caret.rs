//! A native window may composite the entire scene for each caret blink.
//! After a pause in editing, keep the insertion point visible and let the
//! window sleep. No extra timer is needed. The next blink requests a frame.

use std::time::{Duration, Instant};

use i_slint_core::{item_tree::ItemWeak, items::TextInput, window::WindowInner};
use slint::winit_030::winit::event::{TouchPhase, WindowEvent};

const REST_AFTER: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Caret {
    field: ItemWeak,
    offsets: (i32, i32),
    since: Option<Instant>,
    resting: bool,
}

impl Caret {
    pub(super) fn observe(&mut self, window: &slint::Window, event: &WindowEvent) {
        match event {
            WindowEvent::Destroyed => *self = Self::default(),
            // A raw activation can be coalesced by the platform. Keep the
            // field marker until Slint actually changes focus or binding.
            WindowEvent::Focused(_) => self.since = None,
            WindowEvent::RedrawRequested if super::is_focused() => self.draw(window),
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                self.resume(window)
            }
            WindowEvent::MouseInput { state, .. } if state.is_pressed() => self.resume(window),
            WindowEvent::Touch(touch) if touch.phase == TouchPhase::Started => self.resume(window),
            WindowEvent::Ime(_) => self.resume(window),
            _ => {}
        }
    }

    fn draw(&mut self, window: &slint::Window) {
        let inner = WindowInner::from_pub(window);
        let focus = inner.focus_item.borrow();
        if self.field != *focus {
            self.field = focus.clone();
            self.since = None;
            self.resting = false;
        }
        drop(focus);
        let Some(item) = self.field.upgrade() else {
            return;
        };
        let Some(input) = item.downcast::<TextInput>() else {
            return;
        };
        let input = input.as_pin_ref();
        if !input.cursor_visible.has_binding() {
            return;
        }
        if !input.has_focus()
            || !input.enabled()
            || input.read_only()
            || !input.preedit_text().is_empty()
        {
            self.since = None;
            self.resting = false;
            return;
        }
        // A paste or a programmatic edit can arrive long after the key.
        // Notice both selection offsets without retaining any field text.
        let offsets = (
            input.anchor_position_byte_offset(),
            input.cursor_position_byte_offset(),
        );
        if self.resting || offsets != self.offsets {
            self.resting = false;
            self.since = None;
            self.offsets = offsets;
        }
        if self.since.get_or_insert_with(Instant::now).elapsed() >= REST_AFTER {
            // Releasing this binding drops Slint's blinker. The TextInput
            // still handles selections, focus loss, composition and edits.
            input.cursor_visible.set(true);
            self.resting = true;
        }
    }

    fn resume(&mut self, window: &slint::Window) {
        self.since = Some(Instant::now());
        if !std::mem::take(&mut self.resting) {
            return;
        }
        let inner = WindowInner::from_pub(window);
        if self.field != *inner.focus_item.borrow() {
            return;
        }
        let Some(item) = self.field.upgrade() else {
            return;
        };
        let Some(input) = item.downcast::<TextInput>() else {
            return;
        };
        let input = input.as_pin_ref();
        // Slint restarts the native cycle on typing and keyboard movement.
        // A pointer can also move the insertion point inside the same field.
        if input.has_focus()
            && input.enabled()
            && !input.read_only()
            && input.preedit_text().is_empty()
            && !input.cursor_visible.has_binding()
            && input.cursor_visible()
        {
            inner.set_cursor_blink_binding(&input.cursor_visible);
        }
    }
}
