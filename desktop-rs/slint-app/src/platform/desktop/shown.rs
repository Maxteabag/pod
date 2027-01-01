//! Whether the window shows anything. The window system may say that it is
//! covered or minimised (`WindowEvent::Occluded`). Or it only stops handing
//! out frames: an X11 window on another workspace, or behind a display that
//! is off, is still asked to redraw, and the renderer alone learns that no
//! frame comes free. Either way nothing in it moves, and what changes
//! meanwhile is built once, before the first frame that shows again
//! (`App::catch_up`).

use std::cell::Cell;

use slint::ComponentHandle;

use crate::AppWindow;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Hidden {
    covered: bool,
    withheld: bool,
}

impl Hidden {
    fn any(self) -> bool {
        self.covered || self.withheld
    }
}

thread_local! {
    static HIDDEN: Cell<Hidden> = const { Cell::new(Hidden { covered: false, withheld: false }) };
}

/// The window system said whether the window is covered.
pub(super) fn covered(covered: bool) {
    apply(Hidden { covered, ..HIDDEN.with(Cell::get) });
    super::cancel_unfocused_trim();
    if covered {
        crate::trim_memory_if_needed();
    } else {
        crate::note_window_active();
    }
}

/// Before a frame is drawn: whether it can show. A window that rested is
/// brought up to date here, so its first frame is not the old one.
pub(super) fn frame_due(window: &AppWindow) -> bool {
    let withheld = i_slint_renderer_skia::frame_withheld(window.window());
    if !withheld {
        apply(Hidden { withheld, ..HIDDEN.with(Cell::get) });
    }
    !withheld
}

/// After the draw: whether it had a frame to draw into.
pub(super) fn frame_done(window: &AppWindow) {
    let withheld = i_slint_renderer_skia::frame_withheld(window.window());
    apply(Hidden { withheld, ..HIDDEN.with(Cell::get) });
    if !withheld {
        crate::motion::note_redraw();
    }
}

/// Hidden only because no frames come. That lasts as long as a visit to
/// another workspace, so mounted pictures stay (`artifacts_view::pictures`)
/// until the window has been unfocused for a while.
pub fn frames_withheld() -> bool {
    HIDDEN.with(Cell::get) == Hidden { covered: false, withheld: true }
}

fn apply(hidden: Hidden) {
    if HIDDEN.with(|h| h.replace(hidden)) == hidden {
        return;
    }
    if let Some(window) = crate::window() {
        set_shown(&window, !hidden.any());
    }
}

/// Everything that follows from the window showing or not.
pub fn set_shown(window: &AppWindow, shown: bool) {
    let look = window.global::<crate::ChatLook>();
    if look.get_window_shown() == shown {
        return;
    }
    look.set_window_shown(shown);
    crate::platform::diagnostics::window_shown(shown);
    if shown {
        if let Some(app) = crate::app() {
            app.catch_up();
            app.resume_pictures(window);
            crate::scroll_book::measure_soon();
        }
        crate::app::events::check_visible_read();
        crate::note_window_active();
    } else {
        crate::scroll_book::pause();
    }
    crate::panel_webview::window_shown(shown);
    // What nobody can see must not be said to be seen.
    crate::with_window(crate::call_view::sync);
    crate::motion::sync_now();
}
