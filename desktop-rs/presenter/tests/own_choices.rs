//! How the person is asked what their own computer does in an organization.

use clarp_core::i18n;
use clarp_core::own_choices::{Choice, Choices, Matter};
use clarp_presenter::own_choices::{Switch, heading, switches};

fn choices(contact_details: Option<Choice>, agents_read: Option<Choice>) -> Choices {
    Choices { contact_details, agents_read }
}

fn free(on: bool) -> Option<Choice> {
    Some(Choice { on, free: true })
}

#[test]
fn each_choice_says_what_it_does() {
    i18n::set_current("en");
    let all = switches(&choices(free(false), free(true)), "org-alpha");
    assert_eq!(all, [
        Switch {
            matter: Matter::ContactDetails,
            label: "Leave out email addresses and phone numbers".into(),
            // What others have already is not called back.
            note: "From what you share here from now on. What you shared before stays as it is.".into(),
            on: false,
            free: true,
        },
        Switch {
            matter: Matter::AgentsRead,
            label: "Let all my agents read what is shared with everyone".into(),
            // Others wrote it, and it reaches agents that work for nobody but the person.
            note: "They then read what teammates wrote there, and what is shared with your groups. Chats, rooms and calls still need an agent to be let in.".into(),
            on: true,
            free: true,
        },
    ]);
}

/// The person sees what holds, and that it is not theirs to change.
#[test]
fn what_the_organization_decides_is_said_and_cannot_be_changed() {
    i18n::set_current("en");
    let all = switches(&choices(Some(Choice { on: true, free: false }), Some(Choice { on: false, free: false })), "org-alpha");
    let said: Vec<_> = all.iter().map(|one| (one.on, one.free, one.note.as_str())).collect();
    assert_eq!(said, [(true, false, "org-alpha decides this for everyone."), (false, false, "org-alpha decides this for everyone.")]);
}

#[test]
fn a_computer_that_knows_one_choice_is_asked_for_that_one() {
    let all = switches(&choices(free(true), None), "org-alpha");
    assert_eq!(all.iter().map(|one| one.matter).collect::<Vec<_>>(), [Matter::ContactDetails]);
    assert_eq!(switches(&Choices::default(), "org-alpha"), []);
}

#[test]
fn several_computers_are_told_apart() {
    i18n::set_current("en");
    assert_eq!(heading("workstation", false), "On your computer");
    assert_eq!(heading("workstation", true), "On workstation");
    assert_eq!(heading("", true), "On a computer without a name");
}
