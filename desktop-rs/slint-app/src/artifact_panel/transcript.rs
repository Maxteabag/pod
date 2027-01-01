//! What was said in a call, read beside the chat. It stays as it was written.
//! Either of the two who talked can delete it, for both of them.

use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, CallId, OrgKey};
use clarp_presenter::people::transcript_deleted;
use slint::ComponentHandle;

use super::ArtifactPanelBridge;
use crate::control::bindings::*;
use crate::people_view::{self, things};
use crate::{App, AppWindow, control};

thread_local! {
    /// The call whose transcript is on the panel.
    static SHOWN: RefCell<Option<(ChatKey, CallId)>> = const { RefCell::new(None) };
    /// The transcript that was there last, and whether it was deleted here.
    static LAST: RefCell<Option<Last>> = const { RefCell::new(None) };
}

struct Last {
    org: OrgKey,
    id: String,
    deleted: bool,
}

pub(super) fn bind(bridge: &ArtifactPanelBridge<'_>) {
    bridge.bind_delete_transcript(|| crate::with_window(|app, window| delete(app, window)));
}

/// Something else can be on the panel now, and a question is only about what
/// it was asked about.
pub(crate) fn sync(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let on_panel = things::on_panel(window).filter(|_| bridge.get_open());
    let now = on_panel.as_ref().and_then(|(org, id)| app.people.borrow().call_of_transcript(org, id));
    bridge.set_can_delete_transcript(now.is_some());
    if SHOWN.with_borrow(|shown| *shown != now) {
        bridge.set_asks_delete_transcript(false);
        if let Some((org, id)) = on_panel.filter(|_| now.is_some()) {
            LAST.set(Some(Last { org, id, deleted: false }));
        }
        SHOWN.set(now);
    }
}

/// Why a transcript went from the panel: nothing to whoever deleted it here,
/// who knows. None for anything that is no transcript.
pub(crate) fn why_gone(org: &OrgKey, id: &str) -> Option<String> {
    LAST.with_borrow(|last| {
        let last = last.as_ref().filter(|last| last.org == *org && last.id == id)?;
        Some(if last.deleted { String::new() } else { transcript_deleted() })
    })
}

/// Delete asks, Return does it, and Escape leaves everything as it is.
pub(super) fn key(app: &Rc<App>, window: &AppWindow, chord: &str) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_mode() == "list" {
        return false;
    }
    match (chord, bridge.get_asks_delete_transcript()) {
        ("Delete", false) if bridge.get_can_delete_transcript() => bridge.set_asks_delete_transcript(true),
        ("Return" | "Enter", true) => delete(app, window),
        ("Escape", true) => bridge.set_asks_delete_transcript(false),
        _ => return false,
    }
    true
}

/// It is gone for somebody else too, so it is done only after the question,
/// and by nobody whom the person does not let do it.
fn delete(app: &Rc<App>, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let Some((chat, call)) = SHOWN.with_borrow(Clone::clone).filter(|_| bridge.get_asks_delete_transcript()) else { return };
    if control::may_in(app, &chat, Act::Decide) {
        bridge.set_asks_delete_transcript(false);
        LAST.with_borrow_mut(|last| {
            if let Some(last) = last {
                last.deleted = true;
            }
        });
        app.people.borrow_mut().delete_transcript(&chat, &call);
        people_view::settle(app, window);
    }
}
