//! What the Account page says of the organizations one belongs to.

use std::time::Duration;

use clarp_core::org_client::{ActingHost, OrgDevice};
use clarp_core::tr;
use clarp_engine::people::{Account, Link};

use super::devices::{another_reads, computers_then};
use super::pane::BRIEF;

// i18n-screen: Account page

/// How things are with one organization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Belonging {
    pub state: String,
    pub trouble: bool,
    /// Signing in again brings it back.
    pub signed_out: bool,
}

/// `since` is how long the link has been so, and `waits` whether another
/// device has to allow this computer first.
pub fn belongs(link: Link, since: Duration, waits: bool) -> Belonging {
    let lasting = since >= BRIEF;
    let (state, trouble) = match link {
        // i18n: Account page, state of an organization: this computer may not read direct messages until another device of yours says yes
        Link::Connected if waits => (tr!("Waiting for a yes"), true),
        // i18n: Account page, state of an organization while the app reaches it for the first time
        Link::Connecting if !lasting => (tr!("Connecting…"), false),
        Link::Connecting | Link::Offline if lasting => (offline(), true),
        // i18n: Account page, state of an organization (adjective)
        Link::Connected | Link::Offline | Link::Connecting => (tr!("Connected"), false),
        // i18n: Account page, state of an organization: your session there has ended (adjective)
        Link::SignedOut => (tr!("organization" => "Signed out"), true),
        // i18n: Account page, state of an organization that runs a version without profiles and chats between people
        Link::Outdated => (tr!("Needs an update"), true),
        // i18n: Account page, state of an organization that has taken you out (participle)
        Link::Removed => (tr!("Removed"), true),
    };
    Belonging { state, trouble, signed_out: link == Link::SignedOut }
}

/// How long until a connection that is away is said to be, if it still is then.
pub fn settles_in(link: Link, since: Duration) -> Option<Duration> {
    matches!(link, Link::Connecting | Link::Offline).then(|| BRIEF.checked_sub(since)).flatten()
}

fn offline() -> String {
    // i18n: Account page, state of an organization that can't be reached (adjective)
    tr!("Offline")
}

/// Why the profile there can't be changed now.
pub fn profile_note(organization: &str, link: Link, since: Duration) -> Option<String> {
    match link {
        Link::Connected => None,
        Link::Connecting | Link::Offline if since < BRIEF => None,
        // i18n: Account page, under the fields of your profile; {} is the organization's name
        Link::Connecting | Link::Offline => Some(tr!("Can’t reach {}. You can change your profile when it is back.", organization)),
        // i18n: Account page, under the fields of your profile; {} is the organization's name
        Link::SignedOut => Some(tr!("Sign in to {} again to change your profile.", organization)),
        // i18n: Account page, instead of your profile: the organization runs a version without profiles; {} is its name
        Link::Outdated => Some(tr!("{} needs an update before you can have a profile there.", organization)),
        // i18n: under a teammate's name: the organization has taken you out; {} is its name
        Link::Removed => Some(tr!("You don’t belong to {} any more.", organization)),
    }
}

/// The question before an organization is taken off this computer: what goes
/// with it, what becomes of the person's `computers`, and what cannot come
/// back. `spares`: see [`super::own_devices`].
pub fn leaving(organization: &str, link: Link, devices: &[OrgDevice], computers: &[ActingHost], spares: bool) -> String {
    if link == Link::Removed {
        // i18n: Account page, before an organization that has taken you out is removed from the list; {} is its name
        return tr!("This takes {} off this computer.", organization);
    }
    // i18n: Account page, before you leave an organization on this computer; {} is its name
    let mut said = vec![tr!("This signs you out of {} on this computer and removes your chats and drafts there from it. You stay a member.", organization)];
    said.extend(Some(computers_then(devices, computers, spares)).filter(|then| !then.is_empty()));
    let only_here = devices.iter().any(|device| device.current && device.approved) && !another_reads(devices);
    if only_here {
        // i18n: Account page, added to the question about leaving an organization when this is your only device that can read your older messages
        said.push(tr!("None of your other devices can open your older direct messages. If you sign in again, you start without them."));
    }
    said.join(" ")
}

/// Added to the question before the person signs out on this computer: what
/// goes from it where people write to each other (`chats`), and what becomes
/// of their `computers`. `spares`: see [`super::own_devices`].
pub fn signing_out(chats: bool, devices: &[OrgDevice], computers: &[ActingHost], spares: bool) -> String {
    // i18n: Organization, added to the question whether you want to sign out on this computer
    let gone = chats.then(|| tr!("Your direct messages and drafts are removed from this computer."));
    let then = Some(computers_then(devices, computers, spares)).filter(|then| !then.is_empty());
    gone.into_iter().chain(then).collect::<Vec<_>>().join(" ")
}

/// What became of one organization's copy of the profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    pub failed: bool,
}

pub fn outcome(organization: &str, account: &Account) -> Outcome {
    if account.saving || account.upload.is_some() {
        // i18n: Account page, "Use this in all my organizations": still being saved in one of them; {} is its name
        return Outcome { text: tr!("Saving in {}…", organization), failed: false };
    }
    match account.problem.as_ref().or(account.picture_problem.as_ref()) {
        // i18n: a name and what is said about it; {0} is an organization or a person, {1} a sentence
        Some(problem) => Outcome { text: tr!("{0}: {1}", organization, problem), failed: true },
        // i18n: Account page, "Use this in all my organizations": the result in one of them; {} is its name
        None => Outcome { text: tr!("Saved in {}.", organization), failed: false },
    }
}
