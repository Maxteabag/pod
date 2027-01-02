//! The gallery among the other dialogs: what it was opened over, and what
//! opens over it.

use super::{PANEL, Panel, close_image, resume};
use crate::commands::{self, Below};
use crate::{App, AppWindow};

/// The gallery is closed, and what it was opened over is there again. False
/// where that was no dialog about people.
pub(crate) fn uncover(app: &App, window: &AppWindow) -> bool {
    close_image(window);
    let below = PANEL.with_borrow_mut(|panel| panel.below.take());
    below.map(|below| below.show(app, window)).is_some()
}

/// What plays goes on in a window of its own, and the gallery closes for it.
/// Of all that it was opened over only the artifact panel stays.
pub(crate) fn leave(app: &App, window: &AppWindow) {
    let below = PANEL.with_borrow_mut(|panel| panel.below.take());
    commands::close_overlay(app, window);
    if let Some(below) = below {
        below.show_panel(app, window);
    }
}

/// Something opens over the gallery. Another one can be opened before this one
/// is there again.
pub(crate) fn put_aside() -> Below {
    let panel = PANEL.with_borrow_mut(|panel| {
        // What was opened from it still asks where it came from.
        let session = panel.session.clone();
        std::mem::replace(panel, Panel { session, ..Panel::default() })
    });
    Below::dialog(panel.below.as_ref().and_then(Below::panel), move |app, window| {
        PANEL.set(panel);
        resume(app, window);
    })
}
