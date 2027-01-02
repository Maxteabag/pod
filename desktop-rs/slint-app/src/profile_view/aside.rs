//! An agent's profile and the dialogs of its group among the others: what they
//! were opened over, and what opens over them.

use clarp_engine::Change;

use super::{STATE, close, hold_keyboard, refresh, session};
use crate::commands::{self, Below};
use crate::{App, AppWindow, voice_view};

/// Only what the last one of them lay on is left.
fn end() -> Option<Below> {
    STATE.with_borrow_mut(|state| {
        state.below.clear();
        state.under.take()
    })
}

/// They are closed, and the dialog that they were opened over is there again.
/// False where there was none.
pub(crate) fn uncover(app: &App, window: &AppWindow) -> bool {
    end().map(|under| under.show(app, window)).is_some()
}

/// They close for what they lead to. Of all that they were opened over only
/// the artifact panel stays.
pub(crate) fn leave(app: &App, window: &AppWindow) {
    let under = end();
    close(app, window);
    if let Some(under) = under {
        under.leave(app, window);
    }
}

/// The one called `name` is there again, for the agent that it was for.
pub(super) fn again(app: &App, window: &AppWindow, name: &str) {
    commands::open_overlay(app, window, name);
    if name != "profile" {
        return;
    }
    let session = session();
    // The plan and the prompts are those of whoever was looked at last.
    let other = app.engine.borrow().profile_session() != session;
    if other {
        app.engine.borrow_mut().load_agent_profile(&session);
    }
    hold_keyboard(window);
    refresh(app, window, &[Change::Profile]);
}

/// Something opens over the one that is shown. Another agent's can be opened
/// before this one is there again.
pub(crate) fn put_aside(app: &App) -> Below {
    let name = app.overlay.borrow().clone();
    let voices = (name == "voices").then(voice_view::agent);
    let (session, pane, below, under, origin) = STATE.with_borrow_mut(|state| {
        // What was opened from it still asks whose it was.
        (state.session.clone(), state.pane.clone(), std::mem::take(&mut state.below), state.under.take(), std::mem::take(&mut state.origin))
    });
    Below::dialog(under.as_ref().and_then(Below::panel), move |app, window| {
        if let (Some(app), Some((whose, called))) = (crate::app(), &voices) {
            voice_view::open(&app, window, whose, called);
        }
        STATE.with_borrow_mut(|state| {
            state.session = session;
            state.pane = pane;
            state.below = below;
            state.under = under;
            state.origin = origin;
        });
        if voices.is_none() {
            again(app, window, &name);
        }
    })
}
