//! A desktop popup for what a teammate wrote.

use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{DirectSetting, MUTED_FOR_GOOD};
use clarp_core::prefs;
use clarp_engine::people::News;

use crate::platform::desktop::{self, Note};
use crate::{App, AppWindow};

/// The organization has left out what the person muted.
pub(super) fn arrived(app: &Rc<App>, window: &AppWindow, news: &News) {
    tell(app, window, &news.chat, &news.title, &clarp_core::text::plain_preview_text(&news.text));
}

/// Tells of something in a chat with somebody, unless it is being looked at.
pub(crate) fn tell(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, title: &str, text: &str) {
    if looked_at(app, window, chat) {
        return;
    }
    let sound = {
        let engine = app.engine.borrow();
        // Nothing a teammate writes is a decision, which that focus lets through.
        let only_decisions = engine.settings().boolean(clarp_presenter::fleet_brief::DECISIONS_ONLY, false);
        if only_decisions || !crate::app::events::popups_wanted(&engine) {
            return;
        }
        prefs::flag(engine.settings(), "notifysound") && !engine.muted()
    };
    desktop::notify(Note {
        title: title.to_owned(),
        name: title.to_owned(),
        body: text.to_owned(),
        session: app.name_for(chat),
        sound,
        ..Note::default()
    });
}

fn looked_at(app: &App, window: &AppWindow, chat: &ChatKey) -> bool {
    crate::app::events::shows_chats(app, window) && app.active_chat().as_ref() == Some(chat) && app.displays_teammate(chat)
}

/// A button of a popup about `chat` was pressed.
pub(crate) fn clicked(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, key: &str) {
    match key {
        desktop::ANSWER => return crate::call_view::answer(app, window, chat, true),
        desktop::DECLINE => return crate::call_view::decline(app, window, chat),
        // Whoever calls is on the card.
        _ if app.people.borrow().rings().iter().any(|ring| ring.chat == *chat) && key == "default" => return,
        "mark-read" => app.people.borrow_mut().read_all(chat),
        "mute" => app.people.borrow_mut().change(chat, vec![DirectSetting::MutedUntil(Some(MUTED_FOR_GOOD))]),
        _ => super::open(app, window, chat),
    }
    super::settle(app, window);
}
