//! What is said aloud to a teammate. The person's own computer writes it down
//! and is not told whom it is for. Without one the recording itself is sent.

use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::tr;

use super::{list, settle};
use crate::platform::audio::{Delivery, Said};
use crate::{App, AppWindow};

// i18n-screen: voice message

/// Sends it, or puts it with the draft when the person has to decide first.
pub(crate) fn deliver(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, said: Delivery) {
    let Some(writable) = app.people.borrow().person(chat).map(|person| person.writable) else {
        // The organization was left meanwhile.
        let words = if let Said::Words(words) = &said.what { words.text.as_str() } else { "" };
        // i18n: the chat is gone that a dictation was for
        app.engine.borrow_mut().report_undelivered(&tr!("Could not send. Check the connection and try again."), words);
        return;
    };
    // i18n: voice message: the name of the sound file that a teammate gets
    let name = tr!("Voice message") + ".wav";
    let goes = writable && !said.to_draft;
    match said.what {
        Said::Words(words) if goes => {
            app.people.borrow_mut().send(chat, &words.text, Vec::new());
        }
        Said::Sound(wav) if goes => {
            app.people.borrow_mut().send_recording(chat, &name, "audio/wav", wav);
        }
        Said::Words(words) => app.add_to_draft(chat, &words.text),
        Said::Sound(wav) => {
            app.people.borrow_mut().attach_bytes(chat, &name, "audio/wav", wav);
        }
    }
    if goes {
        list::visited(app, chat);
        app.scroll_after_send_in(chat);
    }
    settle(app, window);
}
