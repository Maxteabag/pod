//! What the Account page says of the organizations one belongs to.

use std::time::Duration;

use chrono::{Local, TimeZone};
use clarp_core::i18n::{current, format};
use clarp_core::org_client::OrgDevice;
use clarp_core::tr;
use clarp_engine::people::{Account, Link};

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
/// with it, and what cannot come back.
pub fn leaving(organization: &str, link: Link, devices: &[OrgDevice]) -> String {
    if link == Link::Removed {
        // i18n: Account page, before an organization that has taken you out is removed from the list; {} is its name
        return tr!("This takes {} off this computer.", organization);
    }
    // i18n: Account page, before you leave an organization on this computer; {} is its name
    let usual = tr!("This signs you out of {} on this computer and removes your chats and drafts there from it. You stay a member.", organization);
    let only_here = devices.iter().any(|device| device.current && device.approved) && !another_reads(devices);
    if !only_here {
        return usual;
    }
    // i18n: Account page, added to the question about leaving an organization when this is your only device that can read your older messages
    let lost = tr!("None of your other devices can open your older direct messages. If you sign in again, you start without them.");
    format!("{usual} {lost}")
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

/// A device somebody signed in on as this person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewDevice {
    pub id: String,
    pub name: String,
    pub note: String,
}

/// Those that wait for a yes. A computer that waits itself can give none.
pub fn new_devices(devices: &[OrgDevice]) -> Vec<NewDevice> {
    if !devices.iter().any(|device| device.current && device.approved) {
        return Vec::new();
    }
    let waiting = devices.iter().filter(|device| device.waits() && !device.current);
    waiting.map(|device| NewDevice { id: device.id.clone(), name: device.name.clone(), note: signed_in(device.created_at) }).collect()
}

fn signed_in(at_ms: i64) -> String {
    let Some(at) = Local.timestamp_millis_opt(at_ms).single().filter(|_| at_ms > 0) else { return String::new() };
    let tag = current();
    // i18n: Account page, beside a new device of yours; {0} is a date, {1} a clock time
    tr!("signed in {0} at {1}", format::day_month(tag, at.date_naive()), format::time(tag, at.time(), format::Clock::H24))
}

/// Whether this computer can go on without the older messages: only where no
/// other device is left that could allow it all of them.
pub fn starts_fresh(devices: &[OrgDevice]) -> bool {
    devices.iter().any(|device| device.current && device.waits()) && !another_reads(devices)
}

/// Whether the person can read their older messages on another device too. A
/// computer that only runs agents is none of theirs to read on.
fn another_reads(devices: &[OrgDevice]) -> bool {
    devices.iter().any(|device| !device.current && device.kind != "host" && device.approved)
}

/// What somebody can do whose computer has to be allowed first.
pub fn waiting(devices: &[OrgDevice]) -> String {
    if starts_fresh(devices) {
        // i18n: Account page, this computer may not read your direct messages yet, and you have no other device to allow it on
        tr!("This computer is new, and you have no other device to allow it on. You can go on without the older messages.")
    } else {
        // i18n: Account page, this computer may not read your direct messages yet
        tr!("Allow this computer on another of your devices to see your direct messages.")
    }
}
