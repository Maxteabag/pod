//! What stands under a teammate's name.

use std::time::{Duration, Instant};

use clarp_core::tr;
use clarp_engine::people::{Link, Person};

use super::account::settles_in;

// i18n-screen: a teammate's chat

/// A connection that comes back within this was no loss.
pub(super) const BRIEF: Duration = Duration::from_secs(4);

/// How things are between the person and a teammate.
#[derive(Debug, Clone, Copy)]
pub struct Standing<'a> {
    pub name: &'a str,
    pub organization: &'a str,
    pub link: Link,
    /// How long the connection has been so.
    pub since: Duration,
    /// This computer has to be allowed first.
    pub waits: bool,
    pub refused: Option<&'a str>,
    /// False for somebody who has left.
    pub active: bool,
}

impl<'a> Standing<'a> {
    pub fn of(person: &Person<'a>, now: Instant) -> Self {
        let organization = person.organization;
        Self {
            name: person.name,
            organization: &organization.name,
            link: organization.link,
            since: now.saturating_duration_since(organization.since),
            waits: organization.waits,
            refused: organization.refused.as_deref(),
            active: person.chat.is_none_or(|chat| chat.peer.active) && person.member.is_none_or(|member| member.active),
        }
    }

    /// How long until [`status`] says something else by itself.
    pub fn settles_in(&self) -> Option<Duration> {
        settles_in(self.link, self.since)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    /// Something is wrong, rather than this being who they are.
    pub trouble: bool,
}

/// What stands with a person's name where it could be an agent's.
pub fn team_member(organization: &str) -> String {
    // i18n: under a teammate's name; {} is the organization's
    tr!("Team member, {}", organization)
}

pub fn status(standing: &Standing<'_>) -> Status {
    let Standing { name, organization, .. } = *standing;
    let trouble = if !standing.active && name.is_empty() {
        // i18n: a teammate's profile or chat, the person was removed from the organization
        Some(tr!("This person isn’t in the organization any more."))
    } else if !standing.active {
        // i18n: under a teammate's name; {0} is the person's name, {1} the organization's
        Some(tr!("{0} has left {1}.", name, organization))
    } else {
        match standing.link {
            // i18n: under a teammate's name; {} is the organization's name
            Link::SignedOut => Some(tr!("Sign in to {} again to send messages.", organization)),
            // i18n: under a teammate's name: the organization has taken you out; {} is its name
            Link::Removed => Some(tr!("You don’t belong to {} any more.", organization)),
            // i18n: under a teammate's name: the organization runs a version without chats between people; {} is its name
            Link::Outdated => Some(tr!("{} needs an update before you can write here.", organization)),
            // i18n: under a teammate's name: this computer was signed in and none of the person's other devices confirmed it yet
            _ if standing.waits => Some(tr!("Allow this computer on another of your devices.")),
            // i18n: under a teammate's name; {} is the organization's name. What is written now is sent once it is back
            Link::Connecting | Link::Offline if standing.since >= BRIEF => Some(tr!("Can’t reach {}. Messages are sent later.", organization)),
            _ => standing.refused.map(str::to_owned),
        }
    };
    match trouble {
        Some(text) => Status { text, trouble: true },
        None => Status { text: team_member(organization), trouble: false },
    }
}
