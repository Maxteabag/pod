//! What a dialog was opened over. It is there again once the dialog closes.

use super::{keyboard_region, open_overlay, surface_takes_keyboard};
use crate::people_view::person;
use crate::{App, AppWindow, artifact_panel, artifacts_view, block_view};

/// What a dialog lies on, and what had the keyboard there.
#[derive(Debug, Default)]
pub(crate) struct Below {
    overlay: String,
    panel: bool,
    region: &'static str,
}

impl Below {
    pub(crate) fn now(app: &App, window: &AppWindow) -> Self {
        Self {
            overlay: app.overlay.borrow().clone(),
            panel: window.get_artifact_panel_focused(),
            region: keyboard_region(app, window),
        }
    }

    /// The dialog that was open.
    pub(crate) fn overlay(&self) -> &str {
        &self.overlay
    }

    /// The artifact panel is the dialog that it was, if it is still open.
    /// Whatever closes dialogs would pass it by otherwise.
    pub(crate) fn show_panel(&self, app: &App, window: &AppWindow) -> bool {
        let open = artifact_panel::is_open(window);
        if open && matches!(self.overlay.as_str(), "report" | block_view::OVERLAY) {
            open_overlay(app, window, &self.overlay);
        }
        open
    }

    /// All of it is there again, with the keyboard where it was.
    pub(crate) fn show(&self, app: &App, window: &AppWindow) {
        if self.overlay == person::OVERLAY && person::resume(app, window) {
            return;
        }
        if self.show_panel(app, window) && self.panel {
            window.invoke_focus_artifact_panel();
        } else if !surface_takes_keyboard(window) {
            match self.region {
                "sidebar" => window.invoke_focus_sidebar(),
                "search" => window.invoke_focus_search(),
                "pane" => {
                    artifacts_view::wake_tracking();
                    app.focus_transcript();
                }
                _ => app.focus_composer(),
            }
        }
    }
}
