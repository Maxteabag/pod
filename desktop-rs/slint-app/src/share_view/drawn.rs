//! Puts the sheet on the screen.

use clarp_core::chat_key::UserId;
use clarp_presenter::sharing::Page;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::sheet::Drawing;
use crate::model_sync::{reuse_nested_model_rc, sync_model_rc, sync_model_rc_with, sync_strings};
use crate::people_view::picture_of;
use crate::{App, AppWindow, ShareBridge, ShareOffer, SharePerson, view};

/// The size of the picture beside a name.
const PICTURE: f32 = 30.0;

/// Nothing of it stays in the window.
pub(super) fn clear(app: &App, window: &AppWindow) {
    draw(app, window, &Drawing { org: None, me: None, typed: String::new(), marked: None, page: Page::default() });
}

/// Draws it. A row that is the same stays, with the keyboard on it.
pub(super) fn draw(app: &App, window: &AppWindow, drawing: &Drawing) {
    let Drawing { org, me, typed, marked, page } = drawing;
    let bridge = window.global::<ShareBridge>();
    let portrait = |user: Option<&UserId>| {
        org.as_ref().zip(user).map(|(org, user)| picture_of(app, org, user, PICTURE)).unwrap_or_default()
    };
    bridge.set_title(page.title.as_str().into());
    bridge.set_organization(page.organization.as_str().into());
    sync_strings(&bridge.get_places(), &page.places, |model| bridge.set_places(model));
    bridge.set_place(page.place as i32);
    bridge.set_note(page.note.text.as_str().into());
    bridge.set_trouble(page.note.trouble);
    bridge.set_again(page.note.again);
    bridge.set_can_add(page.can_add);
    bridge.set_typed(typed.as_str().into());

    let people = page.people.iter().map(|person| {
        let called = me.as_ref().filter(|(me, name)| person.user.as_ref() == Some(me) && !name.is_empty());
        SharePerson {
            name: person.name.as_str().into(),
            initial: view::initial(called.map_or(&person.name, |(_, name)| name)),
            portrait: portrait(person.user.as_ref()),
            said: person.said.as_str().into(),
            choices: strings(&person.choices),
            choice: person.choice as i32,
        }
    });
    // An open menu keeps its choices.
    let same = |old: &SharePerson, new: &mut SharePerson| reuse_nested_model_rc(&old.choices, &mut new.choices);
    sync_model_rc_with(&bridge.get_people(), people.collect(), same, |model| bridge.set_people(model));
    let offered = page.offered.iter().map(|offer| ShareOffer {
        name: offer.name.as_str().into(),
        initial: view::initial(&offer.name),
        portrait: portrait(Some(&offer.user)),
        note: offer.note.as_str().into(),
    });
    sync_model_rc(&bridge.get_offered(), offered.collect(), |model| bridge.set_offered(model));
    bridge.set_marked(marked.map_or(-1, |at| at as i32));
    bridge.set_found_note(page.found_note.as_str().into());
    bridge.set_more(page.more);

    sync_strings(&bridge.get_audiences(), &page.audiences, |model| bridge.set_audiences(model));
    bridge.set_audience(page.audience as i32);
    sync_strings(&bridge.get_audience_roles(), &page.audience_roles, |model| bridge.set_audience_roles(model));
    bridge.set_audience_role(page.audience_role as i32);
    bridge.set_widening(page.widening.as_str().into());
    bridge.set_earlier(page.earlier.as_str().into());
    bridge.set_left_out(page.left_out.as_str().into());
    bridge.set_done(page.done.as_str().into());
    bridge.set_ready(page.ready);
    bridge.set_busy(page.busy);
    bridge.set_stop(page.stop.as_str().into());
    bridge.set_question(page.question.as_str().into());
}

fn strings(texts: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(texts.iter().map(|text| SharedString::from(text.as_str())).collect::<Vec<_>>()))
}
