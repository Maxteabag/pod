//! Whatever opens over a dialog, it is there again as it was, however many of
//! them lie over one another, and the last one gives the keyboard back.

use slint::ComponentHandle;

use super::sharing::{PLAN, PLAN_ID, changes, is_down, is_up, people, readers, sheet, shift_s};
use super::things::reach;
use super::*;
use crate::{AccountBridge, PersonBridge, account_view, artifacts_view, publications_view, share_view};

/// What the member writes about themselves here, and never saves.
const HALF: &str = "Counts swans at";

/// The profile of bob in `organization` is open.
fn is_profile(window: &AppWindow, organization: &str) -> bool {
    let bridge = window.global::<PersonBridge>();
    window.get_overlay() == "person" && bridge.get_name() == "bob" && bridge.get_organization() == organization
}

/// The gallery of what bob shared in `organization` is open.
fn is_gallery(app: &App, window: &AppWindow, organization: &str) -> bool {
    window.get_overlay() == publications_view::OVERLAY && publications_view::session() == app.name_for(&person(organization, "bob"))
}

fn open_gallery(app: &Rc<App>, window: &AppWindow, organization: &str) {
    publications_view::open(app, window, &app.name_for(&person(organization, "bob")));
}

fn open_profile(app: &Rc<App>, window: &AppWindow, organization: &str) {
    crate::people_view::person::open(app, window, &person(organization, "bob"));
}

fn is_account(window: &AppWindow) -> bool {
    window.get_overlay() == account_view::OVERLAY && window.global::<AccountBridge>().get_editable() && drawn("account-save").is_some()
}

pub(super) fn walk() -> Vec<Stage> {
    let asked = Rc::new(Cell::new(0));
    let (before, after) = (asked.clone(), asked);
    let written = |window: &AppWindow| String::from(window.global::<AccountBridge>().get_bio());
    vec![
        when("the keyboard is on what everybody can read", reach(PLAN), move |app, _| {
            before.set(changes(app, PLAN_ID).len());
            shift_s();
        }),
        when("its sheet is open once more", |_, window| is_up(window) && people(window).len() == 3, |_, window| {
            sheet(window).invoke_choose_role(1, 1);
            type_text("dav");
        }),
        when("bob is to edit it, and somebody is looked for", |_, window| people(window)[1] == "bob: Can edit" && sheet(window).get_typed() == "dav", account_view::open),
        when("the member's own page lies over the sheet", |_, window| is_account(window), |_, window| {
            check(is_down(window), "which says nothing of anybody meanwhile");
            // From their name to what they write about themselves.
            click("account-name");
            press(Key::Tab);
            ctrl("a");
            type_text(HALF);
        }),
        when("they write something, and do not save it", |_, window| window.global::<AccountBridge>().get_changed(), |app, window| open_gallery(app, window, "org-alpha")),
        when("the gallery of a teammate lies over the page", |app, window| is_gallery(app, window, "org-alpha"), |app, window| open_profile(app, window, "org-beta")),
        when("a profile lies over the gallery", |_, window| is_profile(window, "org-beta"), |app, window| open_gallery(app, window, "org-beta")),
        when("another gallery lies over that", |app, window| is_gallery(app, window, "org-beta"), |app, window| share_view::open(app, window, PLAN_ID)),
        when("a second sheet has what the organization has", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can view", "carol: Can view"], |_, _| press(Key::Escape)),
        // This one goes as a command closes it.
        when("under it is the second gallery", |app, window| is_gallery(app, window, "org-beta"), |app, window| crate::commands::close_overlay(app, window)),
        when("under that is the profile", |_, window| is_profile(window, "org-beta"), |_, _| press(Key::Escape)),
        when("then comes the first gallery", |app, window| is_gallery(app, window, "org-alpha"), |_, _| press(Key::Escape)),
        when("then the page, with what they wrote", move |_, window| is_account(window) && written(window) == HALF && window.global::<AccountBridge>().get_changed(), |_, _| press(Key::Escape)),
        when("and the first sheet, with what they chose", |_, window| is_up(window) && people(window).get(1).is_some_and(|bob| bob == "bob: Can edit"), |_, window| {
            check(sheet(window).get_typed().is_empty() && sheet(window).get_question().is_empty(), &format!("nobody is looked for any more: {:?}", sheet(window).get_typed()));
            type_text("dav");
        }),
        when("it has the keyboard", |_, window| sheet(window).get_typed() == "dav", |_, _| press(Key::Escape)),
        when("Escape takes one thing back", |_, window| is_up(window) && sheet(window).get_typed().is_empty(), |_, _| press(Key::Escape)),
        when("the next one closes it, and the card has the keyboard", |app, window| {
            is_down(window) && window.get_overlay().is_empty() && artifacts_view::selected(app).is_some_and(|card| card == PLAN_ID) && report().transcript_focused
        }, move |app, _| {
            check(changes(app, PLAN_ID).len() == after.get() && readers(PLAN) == ["org", "usr_bob view", "usr_carol view"], &format!("nothing was sent: {:?}", readers(PLAN)));
        }),
    ]
}
