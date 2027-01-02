//! The person's devices in an organization and their computers that run
//! agents there: which there are, which wait for a yes, and what is said
//! before one of them is signed out.

use chrono::{Local, TimeZone};
use clarp_core::i18n::{current, format};
use clarp_core::org_client::{ActingHost, LetInBy, OrgDevice};
use clarp_core::tr;
use clarp_engine::people::SignOut;

// i18n-screen: Account page

/// What ends when one of them is signed out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// Also of a computer that joined by itself: what it does as a computer
    /// ends with its own sign-in.
    Device(String),
    Computer(String),
}

/// A device that the person is signed in on, or one of their computers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnDevice {
    /// Tells it from the others.
    pub id: String,
    pub name: String,
    pub note: String,
    /// The one they sit at, which signs out another way.
    pub current: bool,
    /// Somebody has to allow it to read direct messages.
    pub waits: bool,
    /// What they are asked first, with what goes along.
    pub question: String,
    /// They are also asked whether somebody else may have it, where that makes
    /// a difference.
    pub can_be_stolen: bool,
    way: Way,
}

impl OwnDevice {
    pub fn sign_out(&self, stolen: bool) -> SignOut {
        match &self.way {
            Way::Device(id) => SignOut::Device { id: id.clone(), stolen: stolen && self.can_be_stolen },
            Way::Computer(id) => SignOut::Computer(id.clone()),
        }
    }
}

/// The device at hand first, then the newest. `spares`: the organization
/// leaves a computer in when the device on which it was allowed is signed
/// out. One that has to be allowed itself decides nothing about the others.
pub fn own_devices(organization: &str, devices: &[OrgDevice], computers: &[ActingHost], spares: bool) -> Vec<OwnDevice> {
    if !devices.iter().any(|device| device.current && device.approved) {
        return Vec::new();
    }
    // The organization signs out the ones that it runs.
    let own: Vec<_> = computers.iter().filter(|computer| spares && !computer.managed).collect();
    let as_computer = |device: &OrgDevice| device.kind == "host" && own.iter().any(|computer| is_by(computer, &device.id));
    let mut order: Vec<_> = devices.iter().filter(|device| !as_computer(device)).collect();
    order.sort_by_key(|device| (!device.current, -device.created_at));
    let mut rows: Vec<_> = order.into_iter().map(|device| of_device(device, computers, spares)).collect();
    // Of several that a computer let in, the first is that computer itself.
    let mut themselves = Vec::new();
    rows.extend(own.into_iter().map(|computer| {
        let by = computer.let_in_by.as_ref();
        let joined = by.filter(|by| devices.iter().any(|device| device.kind == "host" && device.id == by.device) && !themselves.contains(&by.device));
        themselves.extend(joined.map(|by| by.device.clone()));
        of_computer(organization, computer, joined, computers)
    }));
    rows
}

fn is_by(computer: &ActingHost, device: &str) -> bool {
    computer.let_in_by.as_ref().is_some_and(|by| by.device == device)
}

/// Whether what was allowed on it is signed out with it each time, and not
/// only when it was stolen. A computer allows itself, on a device of its own
/// that is no app. And on one that nobody let in, a stranger with a copied
/// code could have allowed one.
fn takes_along(device: &OrgDevice) -> bool {
    device.kind != "app" || !device.approved
}

fn of_device(device: &OrgDevice, computers: &[ActingHost], spares: bool) -> OwnDevice {
    let mut question = vec![asks(&device.name)];
    if !spares {
        // i18n: Account page, added to the question whether a device of yours is to be signed out; "it" is that device
        question.push(tr!("Computers that were allowed on it are signed out too."));
    } else {
        let along = names(computers.iter().filter(|computer| is_by(computer, &device.id)));
        if !along.is_empty() {
            question.push(if takes_along(device) {
                goes_too(&along)
            } else {
                // i18n: Account page, added to the question whether a device of yours is to be signed out; {0} is a list of your computers
                tr!("If it’s lost or stolen, what was allowed on it is signed out too: {0}.", along)
            });
        }
        let unknown = names(computers.iter().filter(|computer| computer.let_in_by.is_none() && !computer.managed));
        if !unknown.is_empty() {
            // i18n: Account page, added to the question whether a device of yours is to be signed out; {0} is a list of your computers
            question.push(tr!("Nobody knows where these were allowed, so they stay signed in: {0}.", unknown));
        }
    }
    OwnDevice {
        id: device.id.clone(),
        name: called(&device.name),
        note: if device.current {
            // i18n: Account page, under the name of the device that you use right now (noun phrase)
            tr!("This computer")
        } else if device.kind == "host" {
            runs_agents()
        } else {
            signed_in(device.created_at)
        },
        current: device.current,
        waits: device.waits() && !device.current,
        question: question.join(" "),
        can_be_stolen: spares && !takes_along(device),
        way: Way::Device(device.id.clone()),
    }
}

fn of_computer(organization: &str, computer: &ActingHost, joined: Option<&LetInBy>, computers: &[ActingHost]) -> OwnDevice {
    // i18n: Account page, added to the question whether one of your computers is to be signed out; {} is the organization's name
    let mut question = vec![asks(&computer.name), tr!("This signs the computer out of {} completely. To use it there again, connect it again.", organization)];
    let along = joined.map(|by| names(computers.iter().filter(|other| other.id != computer.id && is_by(other, &by.device)))).unwrap_or_default();
    if !along.is_empty() {
        question.push(goes_too(&along));
    }
    OwnDevice {
        // No device has such an ID.
        id: format!("computer {}", computer.id),
        name: called(&computer.name),
        note: match &computer.let_in_by {
            // i18n: Account page, under the name of one of your computers; {} is the device on which you allowed it
            Some(by) if joined.is_none() && !by.name.is_empty() => tr!("Runs your agents. Allowed on {}.", by.name),
            _ => runs_agents(),
        },
        current: false,
        waits: false,
        question: question.join(" "),
        can_be_stolen: false,
        way: joined.map_or_else(|| Way::Computer(computer.id.clone()), |by| Way::Device(by.device.clone())),
    }
}

/// What becomes of the computers when the person signs out on this one.
/// Empty where there is nothing to say.
pub(super) fn computers_then(devices: &[OrgDevice], computers: &[ActingHost], spares: bool) -> String {
    if !spares {
        // i18n: Account page and Organization, added to the question whether you want to sign out on this computer
        return tr!("Computers that you allowed here are signed out too.");
    }
    let Some(here) = devices.iter().find(|device| device.current) else { return String::new() };
    let allowed = names(computers.iter().filter(|computer| is_by(computer, &here.id)));
    if allowed.is_empty() {
        allowed
    } else if takes_along(here) {
        // i18n: Account page and Organization, added to the question whether you want to sign out on this computer; {0} is a list of your computers
        tr!("What you allowed here is signed out too: {0}.", allowed)
    } else {
        // i18n: Account page and Organization, added to the question whether you want to sign out on this computer; {0} is a list of your computers
        tr!("What you allowed here stays signed in: {0}.", allowed)
    }
}

fn goes_too(computers: &str) -> String {
    // i18n: Account page, added to the question whether one of your devices or computers is to be signed out; "it" is that one, {0} a list of your computers
    tr!("What was allowed on it is signed out too: {0}.", computers)
}

fn names<'a>(computers: impl Iterator<Item = &'a ActingHost>) -> String {
    computers.map(|computer| called(&computer.name)).collect::<Vec<_>>().join(", ")
}

fn called(name: &str) -> String {
    // i18n: Account page, in place of the name of one of your devices or computers that has none
    if name.trim().is_empty() { tr!("Without a name") } else { name.trim().to_owned() }
}

fn asks(name: &str) -> String {
    if name.trim().is_empty() {
        // i18n: Account page, question before one of your devices or computers that has no name is signed out
        tr!("Sign it out?")
    } else {
        // i18n: Account page, question before one of your devices or computers is signed out; {} is its name
        tr!("Sign out {}?", name.trim())
    }
}

fn runs_agents() -> String {
    // i18n: Account page, under the name of one of your computers
    tr!("Runs your agents")
}

fn signed_in(at_ms: i64) -> String {
    let Some(at) = Local.timestamp_millis_opt(at_ms).single().filter(|_| at_ms > 0) else { return String::new() };
    let tag = current();
    // i18n: Account page, under the name of one of your devices; {0} is a date, {1} a clock time
    tr!("Signed in {0} at {1}", format::day_month(tag, at.date_naive()), format::time(tag, at.time(), format::Clock::H24))
}

/// Whether this computer can go on without the older messages: only where no
/// other device is left that could allow it all of them.
pub fn starts_fresh(devices: &[OrgDevice]) -> bool {
    devices.iter().any(|device| device.current && device.waits()) && !another_reads(devices)
}

/// Whether the person can read their older messages on another device too. A
/// computer that only runs agents is none of theirs to read on.
pub(super) fn another_reads(devices: &[OrgDevice]) -> bool {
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
