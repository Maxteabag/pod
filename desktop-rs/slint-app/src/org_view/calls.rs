//! A member from before calls became text is asked once whether theirs do,
//! when they look at their organization. Whoever joins today has read it
//! above the button that joins.

use std::cell::Cell;

use clarp_core::org_client::{Act, Standing};
use clarp_core::people::CALL_TEXT;
use clarp_engine::people::{People, PeopleChange};
use slint::ComponentHandle;

use super::STATE;
use crate::control::bindings::*;
use crate::{App, AppWindow, OrgBridge, people_view};

thread_local! {
    /// The member answered, and what came of it is not here yet.
    static ANSWERED: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_answer_about_calls(|yes| {
        crate::with_window(|app, window| {
            let org = STATE.with_borrow(|st| st.orgs.active.key());
            // Nobody agrees in the member's place.
            let may = if yes { crate::control::may_at_their_word } else { crate::control::may };
            if !may(app, &org, Act::Decide) || (yes && !crate::call_view::can_be_read(app, window)) {
                return;
            }
            ANSWERED.set(true);
            app.people.borrow_mut().answer_standing(&org, if yes { Standing::Always } else { Standing::Off });
            people_view::settle(app, window);
        });
    });
}

/// Whether there is something to ask with the text that this app has.
fn asks(people: &People, org: &clarp_core::org_client::OrgKey) -> bool {
    people.standing(org).is_some_and(|standing| standing.answer.is_none() && standing.available && standing.text == CALL_TEXT)
}

pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    if changes.contains(&PeopleChange::Account) {
        draw(app, window);
    }
}

/// Another organization can be on screen now.
pub(crate) fn draw(app: &App, window: &AppWindow) {
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    let people = app.people.borrow();
    let (asks, lost) = (asks(&people, &org), people.standing_problem(&org).is_some());
    if !asks {
        ANSWERED.set(false);
    }
    let bridge = window.global::<OrgBridge>();
    bridge.set_asks_about_calls(asks);
    bridge.set_calls_answer_lost(asks && lost && ANSWERED.get());
}
