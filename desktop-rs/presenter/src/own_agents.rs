//! What the person's agents and computers may do for them in an organization,
//! and whether something is taken out of what they share, as they choose it.

use clarp_core::org_client::{Act, May, ActingHost, OwnSetting, OwnSettings};
use clarp_core::tr;
use clarp_engine::people::OwnWish;

// i18n-screen: Organization > Overview

/// What a choice is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum About {
    /// All their agents read the chats they are in.
    Readers,
    Act(Act),
    /// Nothing is taken out of what they share.
    Sharing,
    /// The agents on this computer act for them.
    Host(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    On(bool),
    OneOf(May),
}

impl About {
    /// What is asked of the organization. None for an answer to something
    /// else.
    pub fn wish(&self, value: Value) -> Option<OwnWish> {
        match (self, value) {
            (Self::Readers, Value::On(all)) => Some(OwnWish::Setting(OwnSetting::AgentsRead(all))),
            (Self::Act(act), Value::OneOf(may)) => Some(OwnWish::Setting(OwnSetting::AgentsMay(*act, may))),
            (Self::Sharing, Value::On(all)) => Some(OwnWish::Setting(OwnSetting::SharesAsItIs(all))),
            (Self::Host(host), Value::On(acts)) => Some(OwnWish::Host(host.clone(), acts)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub about: About,
    pub label: String,
    pub note: String,
    pub value: Value,
}

impl Row {
    /// Whether `wish` was about this.
    pub fn is_of(&self, wish: &OwnWish) -> bool {
        self.about.wish(self.value).is_some_and(|own| own.is_about(wish))
    }
}

/// Over the choices about all of the person's agents.
pub fn agents_heading() -> String {
    // i18n: Organization, heading over switches and choices about your own agents in this organization
    tr!("What your agents may do")
}

/// Below them, where one of the answers is meant.
pub fn agents_footer(rows: &[Row]) -> String {
    if rows.iter().any(|row| matches!(row.value, Value::OneOf(_))) {
        // i18n: Organization, below choices about your own agents: explains the answers "When you ask" and "Always"
        tr!("“When you ask” means in your own chat with the agent, and “Always” also by itself. When somebody else’s message leads to it, the agent asks you first, also with “Always”.")
    } else {
        String::new()
    }
}

/// The answers, in the order of [`May::ALL`].
pub fn answers() -> [String; May::ALL.len()] {
    [
        // i18n: Organization, answer about what your own agents may do for you (adverb)
        tr!("agents may" => "Never"),
        // i18n: Organization, answer about what your own agents may do for you: once you asked the agent for it
        tr!("agents may" => "When you ask"),
        // i18n: Organization, answer about what your own agents may do for you: also by themselves (adverb)
        tr!("agents may" => "Always"),
    ]
}

/// What the organization lets the person choose. `calls`: people can be
/// called there.
pub fn agents(own: &OwnSettings, calls: bool) -> Vec<Row> {
    let readers = own.agents_read.map(|all| Row {
        about: About::Readers,
        // i18n: Organization, switch under "What your agents may do": all your agents read every chat with people of the organization that you are in (verb phrase)
        label: tr!("Read all your chats"),
        // i18n: Organization, under the switch "Read all your chats"; "they" are the agents
        note: tr!("They need no invitation then, and the people you write with can see that."),
        value: Value::On(all),
    });
    let acts = Act::ALL.into_iter().filter(|act| *act != Act::Call || calls).filter_map(|act| {
        let may = own.may(act)?;
        let (label, note) = words(act);
        Some(Row { about: About::Act(act), label, note, value: Value::OneOf(may) })
    });
    readers.into_iter().chain(acts).collect()
}

fn words(act: Act) -> (String, String) {
    match act {
        Act::Write => (
            // i18n: Organization, under "What your agents may do", with the answers Never, When you ask and Always: an agent writes to people of the organization in your name (verb phrase)
            tr!("Send messages for you"),
            // i18n: Organization, under the choice "Send messages for you"
            tr!("In your name. Each message says which agent wrote it."),
        ),
        Act::Seat => (
            // i18n: Organization, under "What your agents may do", with the answers Never, When you ask and Always: an agent lets itself or another agent into a chat with a person (verb phrase)
            tr!("Let agents into your chats"),
            // i18n: Organization, under the choice "Let agents into your chats"; "they" are your agents, "one" is another agent
            tr!("They can also turn an agent away or take one out. Before they say yes to one that asks, they ask you."),
        ),
        Act::Share => (
            // i18n: Organization, under "What your agents may do", with the answers Never, When you ask and Always: an agent lets others open something of yours (verb phrase)
            tr!("Share things for you"),
            // i18n: Organization, under the choice "Share things for you"; "them" are the things. Both of you: you and the person in the chat
            tr!("Others in the organization can then open them. From a chat they get a copy, and the chat says so to both of you."),
        ),
        Act::Call => (
            // i18n: Organization, under "What your agents may do", with the answers Never, When you ask and Always: an agent rings somebody of the organization for you, or answers when somebody rings (verb phrase)
            tr!("Make and take calls for you"),
            // i18n: Organization, under the choice "Make and take calls for you"
            tr!("This computer is in the call from the start, as if you had begun or answered it yourself."),
        ),
        Act::Decide => (
            // i18n: Organization, under "What your agents may do", with the answers Never, When you ask and Always: an agent presses what otherwise only you can press (verb phrase)
            tr!("Use this app for you"),
            // i18n: Organization, under the choice "Use this app for you"; "they" are your agents, "its" is the app's. The second sentence: whatever the answer is
            tr!("They then see its screen and can press what you can. For some of it, such as these settings and new devices, they always ask you first."),
        ),
    }
}

/// Over the choice about what the person shares.
pub fn sharing_heading() -> String {
    // i18n: Organization, heading over a switch about what you share with others in this organization
    tr!("When you share")
}

/// Whether what looks like a key or a path stays in what the person shares,
/// whichever computer shares it. None where the organization keeps no such
/// choice. That a password would be found is said nowhere, because it isn't.
pub fn sharing(own: &OwnSettings) -> Option<Row> {
    Some(Row {
        about: About::Sharing,
        // i18n: Organization, switch: what looks like a key, or like a path on your computer, is not removed before others get what you share (verb phrase)
        label: tr!("Take nothing out of what you share"),
        // i18n: Organization, under the switch "Take nothing out of what you share"; "it" is what you share. The second sentence: another setting or the organization decides about those
        note: tr!("Keys, passwords and paths on your computer then stay in it. Email addresses and phone numbers are decided separately."),
        value: Value::On(own.shares_as_it_is?),
    })
}

/// Whether the agents on one of the person's computers act for them.
pub fn host(host: &ActingHost, organization: &str) -> Row {
    // i18n: Organization, under the switch "Let its agents act for you"; "above" are the choices under "What your agents may do"
    let mut note = tr!("They may then do what you allow above.");
    if host.managed {
        note.push(' ');
        // i18n: Organization, under the switch "Let its agents act for you"; {} is the organization's name. "Its" is the organization's, "it" the computer
        note.push_str(&tr!("{} runs this computer, so its administrators can read what it reads.", organization));
    }
    Row {
        about: About::Host(host.id.clone()),
        // i18n: Organization, switch under the name of one of your computers: whether its agents may do what you allowed your agents (verb phrase)
        label: tr!("Let its agents act for you"),
        note,
        value: Value::On(host.for_owner),
    }
}
