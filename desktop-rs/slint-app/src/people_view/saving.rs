//! What stands in a teammate's chat is kept as an artifact of the person's
//! own. It opens on the side panel, and there they say who else reads it.

use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Act;
use clarp_core::tr;
use clarp_engine::people::{PeopleChange, SavedWords};
use slint::ComponentHandle;

use super::things::{self, Place};
use crate::{App, AppWindow, ArtifactPanelBridge, BlockBridge, artifact_panel};

// i18n-screen: chat

/// Words on their way to the organization, and where the person was then.
struct Going {
    chat: ChatKey,
    row: String,
    text: String,
    place: Place,
}

thread_local! {
    static GOING: RefCell<Vec<Going>> = const { RefCell::new(Vec::new()) };
}

/// Keeps `text`, which stands in `row` of the chat or was made of that.
pub(crate) fn save(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, row: &str, text: &str) {
    let twice = GOING.with_borrow(|going| going.iter().any(|going| going.chat == *chat && going.row == row && going.text == text));
    // It is kept in the person's name.
    if twice || text.trim().is_empty() || !crate::control::may_in(app, chat, Act::Decide) {
        return;
    }
    let going = Going { chat: chat.clone(), row: row.to_owned(), text: text.to_owned(), place: Place::now(app, window) };
    GOING.with_borrow_mut(|all| all.push(going));
    app.people.borrow_mut().save_words(chat, row, text);
    super::settle(app, window);
}

pub(super) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    for change in changes {
        if let PeopleChange::Saved(saved) = change {
            settled(app, window, saved);
        }
    }
}

fn settled(app: &App, window: &AppWindow, saved: &SavedWords) {
    let going = GOING.with_borrow_mut(|going| {
        let at = going.iter().position(|going| going.chat == saved.chat && going.row == saved.row)?;
        Some(going.remove(at))
    });
    let (ChatKey::Teammate { org, .. }, Ok(id)) = (&saved.chat, &saved.artifact) else {
        let why = saved.artifact.as_ref().err().cloned().unwrap_or_default();
        // i18n: error banner when saving a teammate's message as an artifact failed; {} is the reason
        return app.engine.borrow_mut().report_error(&tr!("Could not save artifact: {}", why));
    };
    // i18n: toast shown after saving a teammate's message as an artifact
    artifact_panel::show_save_toast(window, &tr!("Saved as artifact"));
    window.global::<BlockBridge>().set_saved_answer(saved.row.as_str().into());
    // Whoever went on finds it on the Organization page. So does whoever
    // writes on the side panel meanwhile.
    let panel = window.global::<ArtifactPanelBridge>();
    let waits = going.is_some_and(|going| {
        let writes = panel.get_open() && panel.get_dirty() && panel.get_edit_text() != going.text.as_str();
        going.place == Place::now(app, window) && !writes
    });
    if waits {
        things::open_beside(app, window, &things::name(org, id));
    }
}
