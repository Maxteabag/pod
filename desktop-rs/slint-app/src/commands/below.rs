//! What a dialog was opened over. It is there again once the dialog closes.

use super::{keyboard_region, open_overlay, surface_takes_keyboard};
use crate::people_view::person;
use crate::{App, AppWindow, account_view, artifact_panel, artifacts_view, block_view, profile_view, publications_view, share_view};

/// What a dialog lies on, and what had the keyboard there.
#[derive(Default)]
pub(crate) struct Below {
    /// Brings back the dialog that was open. That one gave its state away, so
    /// another one of its kind can lie over it meanwhile.
    dialog: Option<Box<dyn FnOnce(&App, &AppWindow)>>,
    /// The name that the artifact panel has as a dialog, where it lies below.
    panel: Option<String>,
    /// The panel had the keyboard.
    on_panel: bool,
    region: &'static str,
}

impl Below {
    /// Something opens over what is there now.
    pub(crate) fn now(app: &App, window: &AppWindow) -> Self {
        let overlay = app.overlay.borrow().clone();
        match overlay.as_str() {
            publications_view::OVERLAY => publications_view::put_aside(),
            "profile" => Self::dialog(None, profile_view::resume),
            _ => Self::about_people(app, window).unwrap_or_else(|| Self {
                dialog: None,
                panel: Some(overlay).filter(|name| matches!(name.as_str(), "report" | block_view::OVERLAY)),
                on_panel: window.get_artifact_panel_focused(),
                region: keyboard_region(app, window),
            }),
        }
    }

    /// The same where a dialog about people or about sharing is open, and
    /// None where none is.
    pub(crate) fn about_people(app: &App, window: &AppWindow) -> Option<Self> {
        let overlay = app.overlay.borrow().clone();
        match overlay.as_str() {
            share_view::OVERLAY => Some(share_view::put_aside(app, window)),
            account_view::OVERLAY => Some(account_view::put_aside()),
            person::OVERLAY => Some(person::put_aside()),
            _ => None,
        }
    }

    /// A dialog that `back` brings back. `panel`: what it lies on itself.
    pub(crate) fn dialog(panel: Option<String>, back: impl FnOnce(&App, &AppWindow) + 'static) -> Self {
        Self { dialog: Some(Box::new(back)), panel, ..Self::default() }
    }

    /// The artifact panel, where it lies at the very bottom.
    pub(crate) fn panel(&self) -> Option<String> {
        self.panel.clone()
    }

    /// The artifact panel is the dialog that it was, if it is still open.
    /// Whatever closes dialogs would pass it by otherwise.
    pub(crate) fn show_panel(&self, app: &App, window: &AppWindow) -> bool {
        let open = artifact_panel::is_open(window);
        if let Some(name) = self.panel.as_ref().filter(|_| open) {
            open_overlay(app, window, name);
        }
        open
    }

    /// The dialog closed for what it leads to. Of all that it was opened over
    /// only the artifact panel stays, and that beside it.
    pub(crate) fn leave(&self, app: &App, window: &AppWindow) {
        if self.show_panel(app, window) {
            artifact_panel::leave_fullscreen(window);
        }
    }

    /// All of it is there again, with the keyboard where it was.
    pub(crate) fn show(mut self, app: &App, window: &AppWindow) {
        if let Some(back) = self.dialog.take() {
            return back(app, window);
        }
        let open = self.show_panel(app, window);
        // What was on the panel can have come from the gallery, and be gone.
        if !open && self.panel.is_some_and(|name| publications_view::give_back(app, window, &name)) {
            return;
        }
        if open && self.on_panel {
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
