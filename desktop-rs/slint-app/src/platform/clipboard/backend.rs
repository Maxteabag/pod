//! Slint also reads the clipboard inside TextInput itself, notably after
//! positioning the caret for a middle click. Its synchronous read waits
//! for the owner. Return no inline text and finish the edit asynchronously
//! through the same focused-item path as keyboard paste.

use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

use i_slint_core::platform::{Clipboard, EventLoopProxy, Platform, WindowAdapter};
use i_slint_core::{InternalToken, SlintContextWeak};
use slint::{ComponentHandle, PlatformError};

use super::Request;

pub fn install() -> Result<(), PlatformError> {
    let backend = i_slint_backend_selector::create_backend()?;
    slint::platform::set_platform(Box::new(Desktop(backend))).map_err(PlatformError::SetPlatformError)
}

struct Desktop(Box<dyn Platform>);

impl Platform for Desktop {
    fn clipboard_text(&self, kind: Clipboard) -> Option<String> {
        let request = match kind {
            Clipboard::DefaultClipboard => Request::Text,
            Clipboard::SelectionClipboard => Request::Primary,
            _ => return None,
        };
        let app = crate::app()?;
        let window = crate::window()?;
        crate::platform::keyboard::paste_into_focused_text(window.window(), &app, request);
        None
    }

    fn set_clipboard_text(&self, text: &str, kind: Clipboard) {
        if let Some(path) = super::test_file() {
            if matches!(kind, Clipboard::DefaultClipboard) {
                let _ = std::fs::write(path, text);
            }
            return;
        }
        self.0.set_clipboard_text(text, kind);
    }

    fn bind_context(&self, context: SlintContextWeak, token: InternalToken) {
        self.0.bind_context(context, token);
    }

    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        self.0.create_window_adapter()
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        self.0.run_event_loop()
    }

    fn process_events(
        &self,
        timeout: Option<Duration>,
        token: InternalToken,
    ) -> Result<ControlFlow<()>, PlatformError> {
        self.0.process_events(timeout, token)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        self.0.new_event_loop_proxy()
    }

    fn duration_since_start(&self) -> Duration {
        self.0.duration_since_start()
    }

    fn click_interval(&self) -> Duration {
        self.0.click_interval()
    }

    fn cursor_flash_cycle(&self) -> Duration {
        self.0.cursor_flash_cycle()
    }

    fn open_url(&self, url: &str) -> Result<(), PlatformError> {
        self.0.open_url(url)
    }

    fn debug_log(&self, arguments: std::fmt::Arguments) {
        self.0.debug_log(arguments);
    }
}
