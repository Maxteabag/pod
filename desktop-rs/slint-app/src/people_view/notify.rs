//! A desktop popup for what a teammate wrote.

use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{DirectSetting, MUTED_FOR_GOOD};
use clarp_core::prefs;
use clarp_engine::people::News;

use crate::platform::desktop::{self, Note};
use crate::{App, AppWindow};

/// Tells of a message, unless its chat is being looked at. The organization
/// has left out what the person muted.
pub(super) fn arrived(app: &Rc<App>, window: &AppWindow, news: &News) {
    if looked_at(app, window, &news.chat) {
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
        title: news.title.clone(),
        name: news.title.clone(),
        body: news.text.clone(),
        session: app.name_for(&news.chat),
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
        "mark-read" => app.people.borrow_mut().read_all(chat),
        "mute" => app.people.borrow_mut().change(chat, vec![DirectSetting::MutedUntil(Some(MUTED_FOR_GOOD))]),
        _ => super::open(app, window, chat),
    }
    super::settle(app, window);
}
