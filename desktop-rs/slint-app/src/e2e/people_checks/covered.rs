//! Whatever opens over a dialog, it is there again as it was, however many of
//! them lie over one another, and the last one gives the keyboard back.

use slint::ComponentHandle;

use super::sharing::{PLAN, PLAN_ID, changes, is_down, is_up, people, readers, sheet, shift_s};
use super::things::reach;
use super::*;
use crate::{AccountBridge, PersonBridge, ProfileBridge, VoiceBridge, account_view, artifacts_view, profile_view, publications_view, share_view, voice_view};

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

/// The profile of this agent is open, with what belongs to it.
fn is_agent(app: &App, window: &AppWindow, session: &str) -> bool {
    window.get_overlay() == "profile" && window.global::<ProfileBridge>().get_info().session == session
        && app.engine.borrow().profile_session() == session && crate::commands::context(app, window) == "profile"
}

/// The voices that this agent can have are open.
fn are_voices(window: &AppWindow, name: &str) -> bool {
    let bridge = window.global::<VoiceBridge>();
    window.get_overlay() == "voices" && bridge.get_agent_name() == name && !bridge.get_loading() && bridge.get_voices().row_count() == 2
}

fn ask_for_agent(app: &Rc<App>, window: &AppWindow) {
    crate::commands::run(app, window, "agent-profile");
}

/// The profile of the agent in front lies over this dialog, and goes again.
fn agent_over(what: &str) -> Stage {
    when(format!("the agent’s profile lies over {what}"), |app, window| is_agent(app, window, "rachel"), |_, _| press(Key::Escape))
}

/// The dialogs of two agents lie over one another, and a sheet between them.
fn agents() -> Vec<Stage> {
    let is_list = |window: &AppWindow| window.get_overlay() == publications_view::OVERLAY && publications_view::session() == "rachel";
    let mut steps = vec![
        when("the agent’s profile is asked for", |_, window| window.get_overlay().is_empty(), ask_for_agent),
        when("it is open", |app, window| is_agent(app, window, "rachel"), |_, window| profile_view::open_publications(window, 0)),
        when("what the agent made lies over it", move |_, window| is_list(window), |app, window| profile_view::open(app, window, "mike")),
        when("another agent’s profile lies over both", |app, window| is_agent(app, window, "mike"), |_, window| window.global::<ProfileBridge>().invoke_voice()),
        when("with the voices of that one", |_, window| are_voices(window, "Mike"), |app, window| share_view::open(app, window, PLAN_ID)),
        when("a sheet lies over them", |_, window| is_up(window), |app, window| voice_view::open(app, window, "rachel", "Rachel")),
        when("and the voices of the first one over that", |_, window| are_voices(window, "Rachel"), |_, _| press(Key::Escape)),
        when("under them is the sheet", |_, window| is_up(window) && people(window).len() == 3, |_, _| press(Key::Escape)),
        when("then come the voices of the other one", |_, window| are_voices(window, "Mike"), |_, _| press(Key::Escape)),
        when("and its profile", |app, window| is_agent(app, window, "mike"), |_, _| press(Key::Escape)),
        when("then what the first one made", move |_, window| is_list(window), |_, _| press(Key::Escape)),
        when("and the first profile", |app, window| is_agent(app, window, "rachel"), |_, _| press(Key::Escape)),
        when("the last one gives the keyboard back", |_, window| window.get_overlay().is_empty() && report().transcript_focused, |_, _| {}),
    ];
    steps.extend(go("Rachel", "", || Side::Agent.chat()));
    steps.push(when("Ctrl+H goes to what the agent made", |_, _| report().composer_focused, |_, _| ctrl("h")));
    steps
}

pub(super) fn walk() -> Vec<Stage> {
    let asked = Rc::new(Cell::new(0));
    let (before, after) = (asked.clone(), asked);
    let written = |window: &AppWindow| String::from(window.global::<AccountBridge>().get_bio());
    let mut steps = agents();
    steps.extend([
        when("the keyboard is on what everybody can read", reach(PLAN), move |app, _| {
            before.set(changes(app, PLAN_ID).len());
            shift_s();
        }),
        when("its sheet is open once more", |_, window| is_up(window) && people(window).len() == 3, |_, window| {
            sheet(window).invoke_choose_role(1, 1);
            type_text("dav");
        }),
        when("bob is to edit it, and somebody is looked for", |_, window| people(window)[1] == "bob: Can edit" && sheet(window).get_typed() == "dav", ask_for_agent),
        agent_over("the sheet"),
        when("it is there again, and looks for nobody", |_, window| is_up(window) && people(window).get(1).is_some_and(|bob| bob == "bob: Can edit") && sheet(window).get_typed().is_empty(), |_, _| type_text("dav")),
        when("and has the keyboard", |_, window| sheet(window).get_typed() == "dav", account_view::open),
        when("the member's own page lies over the sheet", |_, window| is_account(window), |_, window| {
            check(is_down(window), "which says nothing of anybody meanwhile");
            // From their name to what they write about themselves.
            click("account-name");
            press(Key::Tab);
            ctrl("a");
            type_text(HALF);
        }),
        when("they write something, and do not save it", |_, window| window.global::<AccountBridge>().get_changed(), ask_for_agent),
        agent_over("the page"),
        when("what they wrote is there again", move |_, window| is_account(window) && written(window) == HALF, |app, window| open_gallery(app, window, "org-alpha")),
        when("the gallery of a teammate lies over the page", |app, window| is_gallery(app, window, "org-alpha"), ask_for_agent),
        agent_over("the gallery"),
        when("the gallery is there again", |app, window| is_gallery(app, window, "org-alpha"), |app, window| open_profile(app, window, "org-beta")),
        when("a profile lies over the gallery", |_, window| is_profile(window, "org-beta"), ask_for_agent),
        agent_over("the teammate’s"),
        when("the teammate’s is there again", |_, window| is_profile(window, "org-beta"), |app, window| open_gallery(app, window, "org-beta")),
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
    ]);
    steps
}
