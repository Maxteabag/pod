//! How the person is asked what their own computer does in an organization.

use clarp_core::own_choices::{Choice, Choices, Matter};
use clarp_core::tr;

// i18n-screen: Organization > Overview

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub matter: Matter,
    pub label: String,
    pub note: String,
    pub on: bool,
    /// The person decides it.
    pub free: bool,
}

/// What stands over the choices of a computer. `several`: the person has more
/// than one in this organization.
pub fn heading(computer: &str, several: bool) -> String {
    if several && computer.trim().is_empty() {
        // i18n: Organization, heading over what one of your own computers does in this organization, where its name isn't known
        tr!("On a computer without a name")
    } else if several {
        // i18n: Organization, heading over what one of your own computers does in this organization; {} is the computer's name
        tr!("On {}", computer)
    } else {
        // i18n: Organization, heading over what your own computer does in this organization
        tr!("On your computer")
    }
}

/// The choices the computer has, in one order.
pub fn switches(choices: &Choices, organization: &str) -> Vec<Switch> {
    let one = |matter, choice: Option<Choice>, label, note| {
        choice.map(|Choice { on, free }| {
            // i18n: Organization, under a setting of your own computer that the organization has decided for all its members; {} is the organization's name
            let note = if free { note } else { tr!("{} decides this for everyone.", organization) };
            Switch { matter, label, note, on, free }
        })
    };
    let contact_details = one(
        Matter::ContactDetails,
        choices.contact_details,
        // i18n: Organization, switch: email addresses and phone numbers are removed from what you share from your own computer (verb phrase)
        tr!("Leave out email addresses and phone numbers"),
        // i18n: Organization, under the switch "Leave out email addresses and phone numbers", which it continues. Others still see them in what was shared earlier
        tr!("From what you share here from now on. What you shared before stays as it is."),
    );
    let agents_read = one(
        Matter::AgentsRead,
        choices.agents_read,
        // i18n: Organization, switch: your own agents, also those that don't work for the organization, may read artifacts shared with all its members (verb phrase)
        tr!("Let all my agents read what is shared with everyone"),
        // i18n: Organization, under the switch "Let all my agents read what is shared with everyone", which it continues. "They" are the agents, and "there" is the organization
        tr!("They then read what teammates wrote there, and what is shared with your groups. Chats, rooms and calls still need an agent to be let in."),
    );
    [contact_details, agents_read].into_iter().flatten().collect()
}
