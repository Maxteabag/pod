//! What was recorded in a call, for as long as there is no text of it. Either
//! of the two who talked can delete it, for both of them.

use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, Call, CallId};
use clarp_core::tr;
use clarp_engine::people::People;
use clarp_presenter::people::call_row;

use crate::{App, AppWindow, control, look, people_view};

/// Nobody is asked about one that is being deleted already.
pub(crate) fn can_go(people: &People, call: &Call) -> bool {
    call.waits_for_text() && !people.deletes_transcript(&call.id)
}

/// The newest of them in a chat.
pub(crate) fn last(app: &App, chat: &ChatKey) -> Option<CallId> {
    let people = app.people.borrow();
    people.calls_in(chat).iter().rev().find(|call| can_go(&people, call)).map(|call| call.id.clone())
}

/// By command, about the chat that is open. False when nothing waits there.
pub(super) fn ask_for_last(app: &Rc<App>, window: &AppWindow) -> bool {
    let Some(chat) = app.active_teammate() else { return false };
    let Some(call) = last(app, &chat) else { return false };
    ask(app, window, chat, call);
    true
}

/// The button under a call in `pane`.
pub(crate) fn ask_in(app: &Rc<App>, window: &AppWindow, pane: &str, row: &str) {
    let Some(chat) = people_view::with(app, pane) else { return };
    let call = {
        let people = app.people.borrow();
        people.calls_in(&chat).iter().find(|call| call_row(call) == row && can_go(&people, call)).map(|call| call.id.clone())
    };
    if let Some(call) = call {
        ask(app, window, chat, call);
    }
}

/// It is gone for somebody else too, so it is done only after the question,
/// and by nobody whom the person does not let do it.
fn ask(app: &Rc<App>, window: &AppWindow, chat: ChatKey, call: CallId) {
    if !control::may_in(app, &chat, Act::Decide) {
        return;
    }
    // i18n: chat with a teammate, title of the question before what was recorded in a call is deleted. There is no transcript of it yet
    let title = tr!("Delete the recording of this call?");
    // i18n: chat with a teammate, under “Delete the recording of this call?”. “It” is the recording, and both of you are the two who talked
    let says = tr!("It goes for both of you, and there will be no transcript. Backups and copies made earlier are not deleted.");
    // i18n: chat with a teammate, button that answers “Delete the recording of this call?” (verb phrase)
    let yes = tr!("Delete recording");
    look::confirm_callback(app, window, title, says, yes, true, move |app, window| {
        if control::may_in(app, &chat, Act::Decide) {
            app.people.borrow_mut().delete_transcript(&chat, &call);
            people_view::settle(app, window);
        }
    });
}
