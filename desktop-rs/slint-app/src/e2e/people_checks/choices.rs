//! What the member's own computer does in an organization is chosen on the
//! Organization page, with the keyboard alone. What the page says is held
//! against what the computer was asked to do.

use slint::ComponentHandle;

use super::page::{focused, tab_to};
use super::*;
use crate::{ComputersBridge, OrgBridge};

const CONTACTS: &str = "Leave out email addresses and phone numbers";
const AGENTS: &str = "Let all my agents read what is shared with everyone";
const FROM_NOW: &str = "From what you share here from now on. What you shared before stays as it is.";
const GROUPS: &str = "They then read what teammates wrote there, and what is shared with your groups. Chats, rooms and calls still need an agent to be let in.";
const DECIDED: &str = "org-alpha decides this for everyone.";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let (chosen, decided) = (out.to_owned(), out.to_owned());
    vec![
        when("Ctrl+7 opens the Organization page again", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("7")),
        when("its overview is chosen", |_, window| window.get_surface() == "organization" && window.global::<OrgBridge>().get_signed_in(), |_, window| {
            check(asked().is_empty(), "nobody was asked to change anything yet");
            window.global::<OrgBridge>().invoke_select_tab("connect".into());
        }),
        when("the page says what the person’s computer does", |_, window| choices(window) == [off(FROM_NOW), kept(false)], |_, window| {
            check(labels(window) == ["On your computer", CONTACTS, AGENTS], &format!("in these words: {:?}", labels(window)));
        }),
        when("Tab goes to the first choice", tab_to(at("org-choice:0:0")), |_, _| press(Key::Space)),
        when("Space turns it on", |_, window| choices(window) == [on(FROM_NOW), kept(false)], move |_, window| {
            check(asked() == [json!({"scrub_contact_info": true})], &format!("the computer was asked for it alone: {:?}", asked()));
            check(problem(window).is_empty(), "nothing went wrong");
            shot(&chosen, "sharing-choices");
            press(Key::Tab);
        }),
        when("Tab leaves it", |_, window| !at("org-choice:0:0")(window, focused(window)), |_, window| {
            check(!at("org-choice:0:1")(window, focused(window)), "and passes over what the organization decides");
            organization_decides("scrub", "owner_decides");
            press(Key::F5);
        }),
        when("F5 shows what it decides now", |_, window| choices(window) == [kept(true), on(GROUPS)], move |_, _| shot(&decided, "sharing-choices-decided")),
        when("Tab goes to the one that is the person’s now", tab_to(at("org-choice:0:1")), |_, _| press(Key::Space)),
        when("Space turns it off", |_, window| choices(window) == [kept(true), off(GROUPS)], |_, _| {
            check(asked().last() == Some(&json!({"personal_agent_read": false})), &format!("the computer was asked for it alone: {:?}", asked()));
            let done = commanded("ui.computers.choose", json!({"arg0": 0, "arg1": 1, "arg2": true}));
            check(is_refused(&done) && asked().len() == 2, &format!("an agent can’t turn it on: {done:?}"));
            organization_decides("scrub", "never");
            press(Key::Space);
        }),
        when("what the organization forbids is refused in words", |_, window| choices(window) == [kept(true), kept(false)], |_, window| {
            check(problem(window) == "Your organization decides this for everyone.", &format!("they are {}", problem(window)));
            ctrl("1");
        }),
        when("Ctrl+1 goes back to the chats again", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}

/// A choice as it is drawn: whether it is on, whether the person decides it,
/// and what stands below it.
type Choice = (bool, bool, String);

fn on(words: &str) -> Choice {
    (true, true, words.to_owned())
}

fn off(words: &str) -> Choice {
    (false, true, words.to_owned())
}

/// The organization decides it.
fn kept(on: bool) -> Choice {
    (on, false, DECIDED.to_owned())
}

fn choices(window: &AppWindow) -> Vec<Choice> {
    let computers = window.global::<ComputersBridge>().get_computers();
    computers.iter().flat_map(|computer| computer.choices.iter().collect::<Vec<_>>()).map(|choice| (choice.on, choice.free, choice.note.to_string())).collect()
}

fn labels(window: &AppWindow) -> Vec<String> {
    let computers = window.global::<ComputersBridge>().get_computers();
    computers.iter().flat_map(|computer| {
        let labels: Vec<_> = computer.choices.iter().map(|choice| choice.label.to_string()).collect();
        [vec![computer.heading.to_string()], labels].concat()
    }).collect()
}

fn problem(window: &AppWindow) -> String {
    window.global::<ComputersBridge>().get_computers().row_data(0).map(|computer| computer.problem.to_string()).unwrap_or_default()
}

/// The row with this switch has the keyboard.
fn at(switch: &'static str) -> impl Fn(&AppWindow, Rect) -> bool {
    move |_, row| drawn(switch).is_some_and(|it| {
        row.0 <= it.0 && row.0 + row.2 >= it.0 + it.2 && row.1 <= it.1 + 1.0 && row.1 + row.3 >= it.1 + it.3 - 1.0 && row.3 < 3.0 * it.3
    })
}

/// What the computer was asked to change.
fn asked() -> Vec<Value> {
    requests("PATCH", "/orgs/org_alpha/settings").into_iter().map(|entry| entry["body"].clone()).collect()
}

fn organization_decides(contact_details: &str, personal_agent_read: &str) {
    let policy = json!({"contact_details": contact_details, "personal_agent_read": personal_agent_read});
    let told = control("/__control/artifact-sharing", &json!({"settings": {"org_alpha": {"policy": policy}}}));
    check(told.is_ok(), &format!("the organization decides: contact details {contact_details}, agents {personal_agent_read}"));
}
