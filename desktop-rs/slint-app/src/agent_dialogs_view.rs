//! Managing the open chat's agent: renaming its contact (RenameAgentDialog
//! .qml), assigning one (AssignAgentDialog.qml), its turn queue
//! (QueueDialog.qml), and the release, retry and terminal actions. The
//! `AgentDialogs` global shows the state kept here.

use crate::control::bindings::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use clarp_core::json;
use clarp_engine::Change;
use serde_json::Value;
use slint::{ComponentHandle, Model, SharedString};

use crate::commands::{close_overlay, open_overlay};
use crate::{AgentDialogs, App, AppWindow, QueuedTurn, pump_now};

pub const RENAME: &str = "rename-agent";
pub const ASSIGN: &str = "assign-agent";
pub const QUEUE: &str = "queue";

const MODES: [&str; 3] = ["auto", "choose", "create"];

#[derive(Default)]
struct Dialogs {
    /// The chat a rename or assignment is for, captured when it opened so
    /// switching panes underneath cannot retarget it.
    session: String,
    current_name: String,
    submitting: bool,
    mode: String,
    queue_session: String,
    queue_drafts: HashMap<String, SharedString>,
    focus_request: i32,
}

thread_local! {
    static STATE: RefCell<Dialogs> = RefCell::new(Dialogs::default());
}

fn state<R>(act: impl FnOnce(&mut Dialogs) -> R) -> R {
    STATE.with(|s| act(&mut s.borrow_mut()))
}

fn overlay(app: &App) -> String {
    app.overlay.borrow().clone()
}

fn focus(window: &AppWindow, target: &str) {
    let request = state(|s| {
        s.focus_request += 1;
        s.focus_request
    });
    let globals = window.global::<AgentDialogs>();
    globals.set_focus_target(target.into());
    globals.set_focus_request(request);
}

/// The open chat when it is an agent's (not a pair room).
fn agent_session(app: &App) -> Option<String> {
    let selected = app.engine.borrow().selected_session().to_owned();
    (!selected.is_empty() && !selected.starts_with("pair:")).then_some(selected.to_string())
}

fn show(app: &App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let globals = window.global::<AgentDialogs>();
    globals.set_connected(engine.connected());
    globals.set_error(engine.error().into());
    let lost_focus = state(|s| {
        globals.set_submitting(s.submitting);
        globals.set_rename_session(s.session.clone().into());
        globals.set_assign_mode(s.mode.clone().into());
        let contacts: Vec<SharedString> =
            engine.assignment_contacts().iter().filter_map(Value::as_object).map(|c| json::string(c, "name").into()).collect();
        let current = globals.get_assign_contact();
        if contacts.is_empty() {
            globals.set_assign_contact(-1);
        } else if current < 0 || current as usize >= contacts.len() {
            globals.set_assign_contact(0);
        }
        crate::model_sync::sync_model_rc(&globals.get_assign_contacts(), contacts, |m| globals.set_assign_contacts(m));
        globals.set_queue_title(engine.chat_name(&s.queue_session).into());
        globals.set_queue_paused(engine.turn_queue_paused());
        globals.set_queue_loading(engine.turn_queue_loading());
        globals.set_queue_error(engine.turn_queue_error().into());
        globals.set_queue_removed(engine.queued_turn_removed(&s.queue_session));
        let items: Vec<QueuedTurn> = engine
            .turn_queue(&s.queue_session)
            .iter()
            .filter_map(Value::as_object)
            .map(|item| {
                let id = json::string(item, "queue_id");
                let id = if id.is_empty() { json::string(item, "id") } else { id };
                let text: SharedString = editable_words(item).into();
                QueuedTurn {
                    edit_note: json::string(item, "edit_note").into(),
                    saving: engine.queued_turn_saving(&s.queue_session, &id),
                    draft: s.queue_drafts.get(id.as_str()).cloned().unwrap_or_else(|| text.clone()),
                    id: id.into(),
                    text,
                    stamp: enqueued(item).into(),
                }
            })
            .collect();
        // A stale snapshot can still match a newer edit (A to B to A)
        // until the PUT and its following GET have both completed.
        if !engine.turn_queue_loading() && engine.turn_queue_error().is_empty() {
            s.queue_drafts.retain(|id, draft| {
                items.iter().any(|row| row.id == id.as_str() && (row.saving || row.text != *draft))
            });
        }
        let focused = globals.get_queue_focus_id();
        let current = globals.get_queue_items();
        let moved = !focused.is_empty() && current.iter().position(|row| row.id == focused)
            != items.iter().position(|row| row.id == focused);
        crate::model_sync::sync_model_rc(&current, items, |m| globals.set_queue_items(m));
        moved
    });
    if lost_focus && window.get_overlay() == QUEUE && !window.get_switcher_open() {
        globals.set_queue_focus_id(SharedString::new());
        focus(window, "queue");
    }
}

fn editable_words(item: &json::Object) -> String {
    item.get("edit_text").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| json::string(item, "text"))
}

/// When a message was queued, as the chat list writes times. The computer
/// sends milliseconds; older ones sent a written timestamp.
fn enqueued(item: &json::Object) -> String {
    let at = match json::integer(item, "enqueued_at") {
        at if at > 0 => at,
        _ => clarp_core::time_format::epoch_ms(&json::string(item, "enqueued_at")).unwrap_or(0),
    };
    crate::view::stamp(at)
}

// The editor is virtualized. Keep its current model row up to date too
// so scrolling off screen and back works without waiting for a Host event.
fn draft(window: &AppWindow, id: &str, text: SharedString) {
    let rows = window.global::<AgentDialogs>().get_queue_items();
    if !id.is_empty()
        && let Some((index, mut row)) = rows.iter().enumerate().find(|(_, row)| row.id == id)
    {
        state(|s| {
            s.queue_drafts.insert(id.to_owned(), text.clone());
        });
        if row.draft != text {
            row.draft = text;
            rows.set_row_data(index, row);
        }
    }
}

// ---- RenameAgentDialog.qml ----------------------------------------------------

fn open_rename(app: &Rc<App>, window: &AppWindow, session: &str) {
    let name = app.engine.borrow().chat_name(session);
    state(|s| {
        s.session = session.to_owned();
        s.current_name = name.clone();
        s.submitting = false;
    });
    app.engine.borrow_mut().clear_error();
    window.global::<AgentDialogs>().set_rename_name(name.into());
    open_overlay(app, window, RENAME);
    pump_now(app);
    show(app, window);
    focus(window, "rename");
}

fn rename_submit(app: &Rc<App>, window: &AppWindow) {
    let value = window.global::<AgentDialogs>().get_rename_name().trim().to_owned();
    let (submitting, current, session) = state(|s| (s.submitting, s.current_name.clone(), s.session.clone()));
    if submitting || value.is_empty() || !app.engine.borrow().connected() {
        return;
    }
    if value == current {
        close_overlay(app, window);
        return;
    }
    state(|s| s.submitting = true);
    app.engine.borrow_mut().clear_error();
    app.engine.borrow_mut().rename_agent(&session, &value);
    pump_now(app);
    show(app, window);
}

// ---- AssignAgentDialog.qml ----------------------------------------------------

fn open_assign(app: &Rc<App>, window: &AppWindow, session: &str, automatic: bool) {
    state(|s| {
        s.session = session.to_owned();
        s.mode = "auto".into();
        s.submitting = false;
    });
    let globals = window.global::<AgentDialogs>();
    globals.set_assign_name("".into());
    globals.set_assign_contact(-1);
    app.engine.borrow_mut().clear_error();
    open_overlay(app, window, ASSIGN);
    app.engine.borrow_mut().load_assignment_contacts(session);
    pump_now(app);
    show(app, window);
    focus(window, "assign");
    if automatic && app.engine.borrow().connected() {
        assign_submit(app, window);
    }
}

fn assign_mode(app: &Rc<App>, window: &AppWindow, mode: &str) {
    if state(|s| s.submitting) {
        return;
    }
    state(|s| s.mode = mode.to_owned());
    show(app, window);
    focus(window, "assign");
}

fn assign_submit(app: &Rc<App>, window: &AppWindow) {
    if state(|s| s.submitting) || !app.engine.borrow().connected() {
        return;
    }
    let globals = window.global::<AgentDialogs>();
    let (mode, session) = state(|s| (s.mode.clone(), s.session.clone()));
    let name = match mode.as_str() {
        "create" => globals.get_assign_name().trim().to_owned(),
        "choose" => {
            let index = globals.get_assign_contact();
            app.engine
                .borrow()
                .assignment_contacts()
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .and_then(Value::as_object)
                .map(|c| json::string(c, "name"))
                .unwrap_or_default()
        }
        _ => String::new(),
    };
    if mode != "auto" && name.is_empty() {
        return;
    }
    state(|s| s.submitting = true);
    app.engine.borrow_mut().assign_contact(&session, &mode, &name);
    pump_now(app);
    show(app, window);
}

// ---- QueueDialog.qml -------------------------------------------------------------

/// Opens a chat's queue (from its composer's queue line).
pub fn open_queue(app: &Rc<App>, window: &AppWindow, session: &str) {
    if session.is_empty() {
        return;
    }
    state(|s| {
        s.queue_drafts.clear();
        s.queue_session = session.to_owned();
    });
    window.global::<AgentDialogs>().set_queue_focus_id(SharedString::new());
    open_overlay(app, window, QUEUE);
    app.engine.borrow_mut().forget_removed_turn(session);
    app.engine.borrow_mut().load_turn_queue(session);
    pump_now(app);
    show(app, window);
    focus(window, "queue");
}

// ---- wiring ------------------------------------------------------------------------

fn close(app: &Rc<App>, window: &AppWindow) {
    let name = overlay(app);
    // An assignment in flight finishes before the dialog goes.
    if name == ASSIGN && state(|s| s.submitting) {
        return;
    }
    if [RENAME, ASSIGN, QUEUE].contains(&name.as_str()) {
        state(|s| {
            s.submitting = false;
            s.queue_drafts.clear();
        });
        close_overlay(app, window);
    }
}

/// The keyboard-map actions this module does; None for others.
pub fn run(app: &Rc<App>, window: &AppWindow, action: &str) -> Option<bool> {
    let switcher_open = app.switcher.borrow().open;
    match action {
        "rename-agent" => {
            if let Some(session) = agent_session(app) {
                open_rename(app, window, &session);
            }
        }
        "assign-agent" | "auto-assign-agent" => {
            if let Some(session) = agent_session(app) {
                open_assign(app, window, &session, action == "auto-assign-agent");
            }
        }
        "release-agent" => {
            let selected = app.engine.borrow().selected_session().to_owned();
            app.engine.borrow_mut().release_agent(&selected);
            pump_now(app);
        }
        "retry-message" => {
            if let Some(teammate) = app.active_teammate() {
                return Some(crate::people_view::menu::retry_latest(app, &teammate));
            }
            app.engine.borrow_mut().retry_latest_failed_message();
            pump_now(app);
        }
        "agent-terminal" => {
            let selected = app.engine.borrow().selected_session().to_owned();
            if app.engine.borrow().is_managed_session(&selected) {
                return Some(false);
            }
            app.engine.borrow_mut().open_agent_terminal(&selected);
            pump_now(app);
        }
        "escape" if !switcher_open && [RENAME, ASSIGN, QUEUE].contains(&overlay(app).as_str()) => close(app, window),
        _ => return None,
    }
    Some(true)
}

/// Follows what the engine reported while a dialog is open.
pub fn refresh(app: &Rc<App>, window: &AppWindow, changes: &[Change]) {
    for change in changes {
        let name = overlay(app);
        let (submitting, session) = state(|s| (s.submitting, s.session.clone()));
        match change {
            Change::AgentMutated(changed) if name == RENAME && submitting && *changed == session => close(app, window),
            Change::AssignmentSucceeded(changed) if name == ASSIGN && submitting && *changed == session => {
                state(|s| s.submitting = false);
                close(app, window);
            }
            Change::AssignmentRequested { session, automatic } if name.is_empty() && !app.switcher.borrow().open => {
                open_assign(app, window, session, *automatic);
            }
            // The answer went with the connection.
            Change::Endpoint => state(|s| s.submitting = false),
            Change::Error if !app.engine.borrow().error().is_empty() => state(|s| s.submitting = false),
            _ => {}
        }
    }
    if [RENAME, ASSIGN, QUEUE].contains(&overlay(app).as_str()) {
        show(app, window);
    }
}

/// Connects the `AgentDialogs` global to this module.
pub fn wire(window: &AppWindow) {
    use crate::with_window;
    let globals = window.global::<AgentDialogs>();
    globals.bind_rename_submit(|| with_window(rename_submit));
    globals.bind_assign_mode_chosen(|mode| with_window(|app, window| assign_mode(app, window, &mode)));
    globals.bind_assign_step(|delta| with_window(|app, window| {
        let current = state(|s| MODES.iter().position(|m| *m == s.mode).unwrap_or(0)) as i32;
        let next = MODES[(current + delta).rem_euclid(MODES.len() as i32) as usize];
        assign_mode(app, window, next);
    }));
    globals.bind_assign_submit(|| with_window(assign_submit));
    globals.bind_queue_open(|session| with_window(|app, window| open_queue(app, window, &session)));
    globals.bind_queue_refresh(|| with_window(|app, window| {
        let session = state(|s| s.queue_session.clone());
        app.engine.borrow_mut().load_turn_queue(&session);
        pump_now(app);
        show(app, window);
    }));
    globals.bind_queue_edited(|id, text| with_window(|_, window| draft(window, &id, text)));
    globals.bind_queue_save(|id, text| with_window(|app, window| {
        let trimmed = text.trim();
        let session = state(|s| s.queue_session.clone());
        if trimmed.is_empty() || app.engine.borrow().queued_turn_saving(&session, &id) {
            return;
        }
        draft(window, &id, trimmed.into());
        app.engine.borrow_mut().update_queued_turn(&id, trimmed);
        pump_now(app);
    }));
    globals.bind_queue_send(|id| with_window(|app, _| {
        app.engine.borrow_mut().send_queued_turn(&id);
        pump_now(app);
    }));
    globals.bind_queue_steer(|id| with_window(|app, _| {
        app.engine.borrow_mut().steer_queued_turn(&id);
        pump_now(app);
    }));
    globals.bind_queue_take_over(|id| with_window(|app, _| {
        app.engine.borrow_mut().take_over_queued_turn(&id);
        pump_now(app);
    }));
    globals.bind_waiting_act(|session, kind, target| with_window(|app, _| {
        crate::queue_strip::act(app, &session, &kind, &target);
        pump_now(app);
    }));
    globals.bind_queue_delete(|id| with_window(|app, _| {
        app.engine.borrow_mut().delete_queued_turn(&id);
        pump_now(app);
    }));
    globals.bind_queue_undo(|| with_window(|app, window| {
        let session = state(|s| s.queue_session.clone());
        app.engine.borrow_mut().restore_removed_turn(&session);
        pump_now(app);
        show(app, window);
    }));
    globals.bind_cancel(|| with_window(close));
}

#[cfg(test)]
mod queue_edit_tests {
    use super::editable_words;

    #[test]
    fn only_the_replacement_is_editable() {
        let mut item = serde_json::Map::new();
        item.insert("text".into(), "Original message (superseded): plain".into());
        assert_eq!(editable_words(&item), "Original message (superseded): plain");
        item.insert("edit_text".into(), "first line\nsecond line".into());
        assert_eq!(editable_words(&item), "first line\nsecond line");
    }
}
