//! The `?` overlay in the window: built for where the keyboard is, and the
//! keyboard given back there when it closes.

use std::cell::Cell;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, AppWindow, DialogsBridge, HelpGroup, Hint, commands};

pub const OVERLAY: &str = "help";

enum Origin {
    Transcript,
    Sidebar,
    Composer { pane: SharedString, session: String },
}

thread_local! {
    static ORIGIN: Cell<Origin> = const { Cell::new(Origin::Transcript) };
}

pub fn open(app: &App, window: &AppWindow) {
    let state = commands::context(app, window);
    let on_card = state == "pane" && crate::artifacts_view::selected(app).is_some();
    let help = crate::help::help(
        state,
        on_card,
        commands::vim_on(app),
        &commands::overrides(app),
    );
    // Card inputs and artifact editors share the composer keymap. Only
    // the chat draft should regain the insertion point on dismissal.
    let origin = match state {
        "sidebar" => Origin::Sidebar,
        "composer" if app.active_report().composer_focused => Origin::Composer {
            pane: app.active_id(),
            session: app.active_session(),
        },
        _ => Origin::Transcript,
    };
    ORIGIN.with(|o| o.set(origin));
    let groups: Vec<HelpGroup> = help
        .groups
        .into_iter()
        .map(|g| HelpGroup {
            title: g.title.into(),
            items: ModelRc::new(VecModel::from(
                g.items
                    .into_iter()
                    .map(|i| Hint {
                        keys: i.keys.into(),
                        label: i.label.into(),
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect();
    let dialogs = window.global::<DialogsBridge>();
    dialogs.set_help_title(help.title.into());
    dialogs.set_help_groups(ModelRc::new(VecModel::from(groups)));
    dialogs.set_help_footer(help.footer.into());
    commands::open_overlay(app, window, OVERLAY);
}

/// Restore focus without sending the next keystroke to a different draft.
pub fn give_back(app: &App, window: &AppWindow) -> bool {
    let origin = ORIGIN.with(|o| o.replace(Origin::Transcript));
    if window.get_surface() != "chats" {
        return false;
    }
    match origin {
        Origin::Sidebar => window.invoke_focus_sidebar(),
        Origin::Composer { pane, session }
            if app.active_id() == pane && app.active_session() == session =>
        {
            app.focus_composer();
        }
        _ => app.focus_transcript(),
    }
    true
}
