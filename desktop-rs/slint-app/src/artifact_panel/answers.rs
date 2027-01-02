//! An agent's answer is kept as an artifact: as it was said, or as the
//! person left it on the panel. Each time makes one more artifact, so an
//! answer goes once at a time, and what comes back speaks for the words that
//! were sent and not for what the person wrote since.

use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::chat_key::Session;
use clarp_core::org_client::Act;
use clarp_core::tr;
use slint::{ComponentHandle, SharedString};

use super::canvas::{self, CanvasKey};
use super::{CURRENT_CANVAS_KEY, CURRENT_MESSAGE, differences, show_save_toast, viewer};
use crate::people_view::{self, things};
use crate::{App, AppWindow, ArtifactPanelBridge, control};

// i18n-screen: Canvas and artifacts

/// An answer on its way to be an artifact.
struct Going {
    ticket: String,
    /// The answer, and the computer that has it.
    key: CanvasKey,
    text: SharedString,
    /// The person wrote in it.
    edited: bool,
    /// They wrote on and saved again meanwhile.
    again: bool,
}

thread_local! {
    static GOING: RefCell<Vec<Going>> = const { RefCell::new(Vec::new()) };
}

/// Saves an assistant message from a chat pane as a persistent `document`
/// artifact via `POST /artifacts`.
pub fn save_message_as_artifact(app: &Rc<App>, window: &AppWindow, pane_id: &str, message_id: &str) {
    if let Some(chat) = people_view::with(app, pane_id) {
        let text = crate::select_text::message_text(app, pane_id, message_id).unwrap_or_default();
        return people_view::saving::save(app, window, &chat, message_id, &text);
    }
    let session = app.session_of(pane_id);
    let key = viewer::chat_key(&app.engine.borrow(), &session, message_id);
    let Some(key) = key else { return recipient_unavailable(window) };
    let Some(markdown) = crate::select_text::message_text(app, pane_id, message_id) else {
        return;
    };
    send(app, window, key, &session, message_id, markdown.into(), false);
}

/// Whether whoever asks may have the words on the panel sent on.
pub(super) fn may_send(app: &App, window: &AppWindow) -> bool {
    match things::words_beside(window) {
        // It is kept in the person's name.
        Some((chat, _)) => control::may_in(app, &chat, Act::Decide),
        // What the person wrote and did not save goes on when they say so.
        None => !window.global::<ArtifactPanelBridge>().get_dirty() || control::at_their_word(),
    }
}

/// The same for what is on the panel, as the person left it there.
pub(super) fn save_current(app: &Rc<App>, window: &AppWindow) {
    if !may_send(app, window) {
        return;
    }
    let bridge = window.global::<ArtifactPanelBridge>();
    let edited = bridge.get_dirty();
    if let Some((chat, row)) = things::words_beside(window) {
        let text = if edited { bridge.get_edit_text() } else { bridge.get_source_text() };
        return people_view::saving::save(app, window, &chat, &row, &text);
    }
    let Some(ctx) = CURRENT_MESSAGE.with_borrow(Clone::clone) else { return };
    let key = CURRENT_CANVAS_KEY.with_borrow(Clone::clone).filter(|key| viewer::message_current(&app.engine.borrow(), key, &ctx));
    let Some(key) = key else { return recipient_unavailable(window) };
    let text = if edited { bridge.get_edit_text() } else { ctx.markdown.into() };
    send(app, window, key, &Session::new(&ctx.session), &ctx.message_id, text, edited);
}

fn send(app: &Rc<App>, window: &AppWindow, key: CanvasKey, session: &Session, message_id: &str, text: SharedString, edited: bool) {
    let waits = GOING.with_borrow_mut(|going| {
        let engine = app.engine.borrow();
        let going = going.iter_mut().find(|going| going.key == key && engine.is_saving_answer(&going.ticket))?;
        going.again |= edited && going.text != text;
        Some(())
    });
    if waits.is_some() {
        // i18n: toast, an assistant answer is being kept as an artifact
        return show_save_toast(window, &tr!("Saving…"));
    }
    let ticket = app.engine.borrow_mut().save_answer_as_artifact(session, message_id, &text);
    if let Some(ticket) = ticket {
        GOING.with_borrow_mut(|going| going.push(Going { ticket, key, text, edited, again: false }));
        crate::pump_now(app);
    }
}

/// Says which answers the Host has saved, on the message and in the toast.
pub fn show_saved_answers(app: &App, window: &AppWindow) {
    let saved = app.engine.borrow_mut().take_saved_answers();
    let over: Vec<Going> = {
        let engine = app.engine.borrow();
        GOING.with_borrow_mut(|going| going.extract_if(.., |going| !engine.is_saving_answer(&going.ticket)).collect())
    };
    let here = CURRENT_CANVAS_KEY.with_borrow(Clone::clone);
    if let Some(going) = over.into_iter().find(|going| here.as_ref() == Some(&going.key)) {
        let bridge = window.global::<ArtifactPanelBridge>();
        if saved.iter().any(|answer| answer.ticket == going.ticket) {
            // Whoever took back what they wrote reads what was said.
            if going.edited && bridge.get_dirty() && going.text != bridge.get_source_text() {
                canvas::take_text(window, going.text);
                differences::show(app, window);
            }
            bridge.set_saved_artifact(!bridge.get_dirty());
        }
        if going.again && bridge.get_dirty() {
            slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_window(save_current));
        }
    }
    let Some(last) = saved.last() else { return };
    // i18n: toast shown after saving an assistant answer as an artifact
    show_save_toast(window, &tr!("Saved as artifact"));
    window.global::<crate::BlockBridge>().set_saved_answer(last.message_id.as_str().into());
}

pub(super) fn recipient_unavailable(window: &AppWindow) {
    // i18n: the original chat or computer pairing is no longer available
    show_save_toast(window, &tr!("Chat unavailable. Reopen the original item."));
}
