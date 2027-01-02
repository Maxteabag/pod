//! Choosing an agent of one's own to bring into the chat with a teammate, on
//! the profile of the teammate.

use std::cell::RefCell;

use clarp_core::chat_key::{ChatKey, Session};
use clarp_core::org_client::{Act, SeatHistory};
use clarp_engine::people::Person;
use clarp_presenter::people::{Offer, invitation, offers};

use crate::model_sync::sync_strings;
use crate::{App, PersonBridge};

#[derive(Default)]
pub(super) struct Choice {
    offers: Vec<(Offer, String)>,
    agent: Option<Session>,
    history: SeatHistory,
}

thread_local! {
    static CHOICE: RefCell<Choice> = RefCell::default();
}

/// The profile of the person `chat` is with was opened. Which agents work for
/// their organization is asked anew each time.
pub(super) fn begin(app: &App, chat: &ChatKey) {
    CHOICE.take();
    let computers = app.engine.borrow().own_computers();
    app.people.borrow_mut().look_at_own_agents(chat, computers);
}

/// Somebody else's profile can be opened before this one is there again.
pub(super) fn put_aside() -> Choice {
    CHOICE.take()
}

impl Choice {
    pub(super) fn put_back(self) {
        CHOICE.set(self);
    }
}

pub(super) fn pick_agent(index: i32) {
    CHOICE.with_borrow_mut(|choice| {
        let picked = usize::try_from(index).ok().and_then(|index| choice.offers.get(index));
        choice.agent = picked.map(|(offer, _)| offer.agent.clone());
    });
}

pub(super) fn pick_history(history: SeatHistory) {
    CHOICE.with_borrow_mut(|choice| choice.history = history);
}

/// Brings the chosen agent in. To let somebody else read what two people
/// write is for the person to do, or for whom they let do it. One that asked
/// before and got no yes waits for their own word. Which those are only the
/// organization knows, and it says so then.
pub(super) fn invite(app: &App, chat: &ChatKey) {
    if !crate::control::may_in(app, chat, Act::Seat) {
        return;
    }
    let choice = CHOICE.take();
    let chosen = choice.offers.into_iter().find(|(offer, _)| Some(&offer.agent) == choice.agent.as_ref());
    if let Some((offer, _)) = chosen {
        app.people.borrow_mut().invite_agent(chat, &offer.agent, &offer.name, choice.history);
    }
}

/// Which agents can be invited, and what the chosen one would get to read.
pub(super) fn fill(app: &App, bridge: &PersonBridge<'_>, chat: &ChatKey, person: &Person<'_>) {
    let people = app.people.borrow();
    let engine = app.engine.borrow();
    let own = people.own_agents(chat).into_iter().filter_map(|own| {
        // It speaks under the name its computer has for it.
        let name = engine.roster().find(&own.session)?.persona.clone();
        let managed_by = own.computer.managed_by.as_ref().map(|by| if by.is_empty() { &person.organization.name } else { by });
        Some(Offer {
            agent: own.session,
            name,
            computer: own.computer.name.clone(),
            host_id: own.host_id.to_owned(),
            managed_by: managed_by.cloned(),
        })
    });
    let found = person.chat.map(|direct| offers(own.collect(), direct)).unwrap_or_default();
    CHOICE.with_borrow_mut(|choice| {
        choice.offers = found;
        let at = choice.agent.as_ref().and_then(|agent| choice.offers.iter().position(|(offer, _)| offer.agent == *agent));
        let about = at.map(|at| {
            let offer = &choice.offers[at].0;
            invitation(&offer.name, person.name, &offer.computer, offer.managed_by.as_deref(), choice.history)
        });
        sync_strings(&bridge.get_my_agents(), choice.offers.iter().map(|(_, label)| label), |agents| bridge.set_my_agents(agents));
        sync_strings(&bridge.get_my_agent_ids(), choice.offers.iter().map(|(offer, _)| &*offer.agent), |ids| bridge.set_my_agent_ids(ids));
        bridge.set_invite_index(at.map_or(-1, |at| at as i32));
        bridge.set_invite_all(choice.history == SeatHistory::All);
        bridge.set_invite_about(about.unwrap_or_default().into());
    });
}
