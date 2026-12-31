//! The Edit history dialog (`ui/edit_history.slint`): every version of a
//! reply its agent corrected in place, opened by the Edited label under it.
//! A correction that arrives while it is open shows at once.

use std::cell::RefCell;

use clarp_engine::Change;
use clarp_presenter::edit_history::{Version, versions};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::control::bindings::*;
use crate::{App, AppWindow, EditHistoryBridge, EditVersion};

pub const OVERLAY: &str = "edit-history";

thread_local! {
    /// The chat and the message whose versions show, and those versions.
    static SHOWN: RefCell<(String, String, Vec<Version>)> = const { RefCell::new((String::new(), String::new(), Vec::new())) };
}

fn read(app: &App, session: &str, id: &str) -> Vec<Version> {
    let engine = app.engine.borrow();
    engine
        .conversation(session)
        .and_then(|c| c.rows().iter().find(|m| m.id == id))
        .map(|m| versions(m, &chrono::Local::now()))
        .unwrap_or_default()
}

fn show(window: &AppWindow, versions: &[Version]) {
    let rows: Vec<EditVersion> = versions
        .iter()
        .map(|v| EditVersion {
            label: v.label.as_str().into(),
            when: v.when.as_str().into(),
            reason: v.reason.as_str().into(),
            blocks: ModelRc::new(VecModel::from(crate::view::coalesce_plain_prose(crate::live_view::message_blocks(&v.text)))),
        })
        .collect();
    window.global::<EditHistoryBridge>().set_versions(ModelRc::new(VecModel::from(rows)));
}

/// Opens the versions of message `id` in pane `pane`'s chat.
pub fn open(app: &App, window: &AppWindow, pane: &str, id: &str) {
    let session = app.session_of(pane);
    let versions = read(app, &session, id);
    if versions.is_empty() {
        return;
    }
    show(window, &versions);
    SHOWN.with(|s| *s.borrow_mut() = (session.to_string(), id.to_owned(), versions));
    crate::commands::open_overlay(app, window, OVERLAY);
}

/// Shows a newer correction of the open message. One that is no longer in
/// the chat keeps what the dialog already says.
pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if *app.overlay.borrow() != OVERLAY {
        return;
    }
    let (session, id) = SHOWN.with(|s| {
        let shown = s.borrow();
        (shown.0.clone(), shown.1.clone())
    });
    if !changes.iter().any(|c| matches!(c, Change::Conversation(changed) if *changed == session)) {
        return;
    }
    let versions = read(app, &session, &id);
    if versions.is_empty() || SHOWN.with(|s| s.borrow().2 == versions) {
        return;
    }
    show(window, &versions);
    SHOWN.with(|s| s.borrow_mut().2 = versions);
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<EditHistoryBridge>();
    bridge.bind_open(|pane, id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open(&app, &window, &pane, &id);
        }
    });
    bridge.bind_close(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::commands::close_overlay(&app, &window);
        }
    });
}
