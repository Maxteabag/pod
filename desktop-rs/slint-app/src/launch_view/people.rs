//! People in New chat. They are looked up at their organizations, and no
//! computer is told about them.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::{Link, PeopleChange};
use clarp_presenter::launch::ContactCardVm;
use clarp_presenter::people::listed;
use slint::ComponentHandle;

use super::{HUB, close_hub, hub, overlay_is, show};
use crate::{App, AppWindow, ContactCard, LaunchHub, people_view};

/// How long typing waits before the organizations are asked.
const DELAY: Duration = Duration::from_millis(120);
/// A person's row is called this, and what the window calls their chat.
const PERSON: &str = "person:";
/// The size of the picture in a row.
const PICTURE: f32 = 36.0;

thread_local! {
    static TIMER: slint::Timer = slint::Timer::default();
}

/// Everybody is looked up as the dialog opens.
pub(super) fn begin(app: &App) {
    TIMER.with(slint::Timer::stop);
    app.people.borrow_mut().look_up("");
    list(app);
}

/// Those already found are filtered at once, and the organizations are asked
/// when the typing pauses.
pub(super) fn typed(app: &App) {
    list(app);
    TIMER.with(|timer| timer.start(slint::TimerMode::SingleShot, DELAY, || {
        crate::with_window(|app, window| {
            if overlay_is(app, HUB) {
                let query = hub(|state| state.query.clone());
                app.people.borrow_mut().look_up(&query);
                people_view::settle(app, window);
            }
        });
    }));
}

pub(super) fn further(app: &Rc<App>, window: &AppWindow) {
    app.people.borrow_mut().look_further();
    people_view::settle(app, window);
}

/// Puts who was found and fits what is typed into the dialog's state.
fn list(app: &App) {
    let query = hub(|state| state.query.clone());
    let people = app.people.borrow();
    let found = people.found();
    let chats: HashSet<ChatKey> = people.chats().into_iter().map(|row| row.chat).collect();
    let rows = listed(found, &query, |chat| format!("{PERSON}{}", app.name_for(chat)), |chat| chats.contains(chat));
    let offered = people.organizations().iter().any(|org| org.link == Link::Connected && org.abilities.direct_messages);
    hub(|state| {
        state.people = rows;
        state.people_offered = offered;
        state.looking = found.loading;
        state.people_problem = found.problem.clone().unwrap_or_default();
    });
}

/// Something about people changed while the dialog is open.
pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    let theirs = |change: &PeopleChange| {
        matches!(change, PeopleChange::Found | PeopleChange::Picture(..) | PeopleChange::Chats | PeopleChange::Account)
    };
    if overlay_is(app, HUB) && changes.iter().any(theirs) {
        list(app);
        show(app, window);
    }
}

pub(super) fn chosen(app: &App, key: &str) -> Option<ChatKey> {
    app.teammate(key.strip_prefix(PERSON)?)
}

/// Opens the chat with the person whose row was chosen.
pub(super) fn open(app: &Rc<App>, window: &AppWindow, key: &str) {
    if let Some(chat) = chosen(app, key) {
        people_view::open(app, window, &chat);
        close_hub(app, window);
    }
}

pub(super) fn card(app: &App, row: ContactCardVm) -> ContactCard {
    let chat = row.team.then(|| chosen(app, &row.key)).flatten();
    let mark = chat.as_ref().and_then(|chat| people_view::mark_of(app, chat));
    ContactCard {
        key: row.key.into(),
        name: row.name.into(),
        subtitle: row.subtitle.into(),
        initial: row.initial.into(),
        in_chat: row.in_chat,
        team: row.team,
        portrait: chat.map(|chat| people_view::portrait(app, &chat, PICTURE)).unwrap_or_default(),
        has_mark: mark.is_some(),
        mark: mark.unwrap_or_default(),
    }
}

pub(super) fn show_note(app: &App, window: &AppWindow, note: String) {
    let hub = window.global::<LaunchHub>();
    hub.set_people_note(note.into());
    let people = app.people.borrow();
    hub.set_more_people(people.found().more && !people.found().loading);
}
