//! What the Account page says of the organizations one belongs to.

use std::time::Duration;

use clarp_core::org_client::{ActingHost, LetInBy, OrgDevice};
use clarp_engine::people::{Account, Link};
use clarp_presenter::people::{Outcome, belongs, leaving, outcome, profile_note, signing_out, starts_fresh, waiting};

const LONG: Duration = Duration::from_secs(60);
const BRIEF: Duration = Duration::from_secs(1);

fn state(link: Link, since: Duration) -> (String, bool, bool) {
    let said = belongs(link, since, false);
    (said.state, said.trouble, said.signed_out)
}

#[test]
fn each_organization_says_how_it_stands() {
    for (link, since, text, trouble, signed_out) in [
        (Link::Connected, BRIEF, "Connected", false, false),
        (Link::Connecting, BRIEF, "Connecting…", false, false),
        (Link::Connecting, LONG, "Offline", true, false),
        // One that comes back at once was no loss.
        (Link::Offline, BRIEF, "Connected", false, false),
        (Link::Offline, LONG, "Offline", true, false),
        (Link::SignedOut, BRIEF, "Signed out", true, true),
        (Link::Outdated, BRIEF, "Needs an update", true, false),
        (Link::Removed, BRIEF, "Removed", true, false),
    ] {
        assert_eq!(state(link, since), (text.into(), trouble, signed_out), "{link:?} {since:?}");
    }
}

/// Everything but the chats works on a computer that is not allowed yet.
#[test]
fn a_computer_that_waits_says_so_where_it_is_connected() {
    let waiting = belongs(Link::Connected, LONG, true);
    assert_eq!((waiting.state.as_str(), waiting.trouble), ("Waiting for a yes", true));
    assert_eq!(belongs(Link::SignedOut, LONG, true).state, "Signed out");
}

#[test]
fn a_profile_can_be_changed_where_the_organization_answers() {
    let note = |link, since| profile_note("org-alpha", link, since);
    assert_eq!(note(Link::Connected, LONG), None);
    assert_eq!(note(Link::Offline, BRIEF), None, "one that comes back at once was no loss");
    for (link, text) in [
        (Link::Offline, "Can’t reach org-alpha. You can change your profile when it is back."),
        (Link::Connecting, "Can’t reach org-alpha. You can change your profile when it is back."),
        (Link::SignedOut, "Sign in to org-alpha again to change your profile."),
        (Link::Outdated, "org-alpha needs an update before you can have a profile there."),
        (Link::Removed, "You don’t belong to org-alpha any more."),
    ] {
        assert_eq!(note(link, LONG).as_deref(), Some(text), "{link:?}");
    }
}

/// Somebody who signs in again is on a new device. Without another one to
/// allow it, what was said before stays closed.
#[test]
fn leaving_says_what_goes_and_what_cannot_come_back() {
    let (desktop, phone) = (device("desktop", "app", true, true), device("phone", "app", false, true));
    let host = device("workstation", "host", false, true);
    let said = |link, devices: &[OrgDevice]| leaving("org-alpha", link, devices, &[], true);
    let usual = said(Link::Connected, &[desktop.clone(), phone.clone()]);
    assert_eq!(usual, "This signs you out of org-alpha on this computer and removes your chats and drafts there from it. You stay a member.");
    let last = said(Link::Connected, &[desktop.clone(), host.clone()]);
    assert!(last.starts_with(&usual) && last.ends_with("If you sign in again, you start without them."), "{last}");
    let waits = device("desktop", "app", true, false);
    assert_eq!(said(Link::Connected, &[waits, host]), usual, "it never could open them");
    assert_eq!(said(Link::Offline, &[]), usual, "nobody knows");
    assert_eq!(said(Link::Removed, &[desktop]), "This takes org-alpha off this computer.");
}

/// What was allowed on this computer goes on reading and writing there. An
/// older organization ends it with this computer's sign-in.
#[test]
fn leaving_says_what_becomes_of_the_computers() {
    let mine = [device("desktop", "app", true, true), device("phone", "app", false, true)];
    let computer = |name: &str, by: &str| ActingHost {
        id: format!("hst_{name}"),
        name: name.into(),
        managed: false,
        for_owner: true,
        let_in_by: Some(LetInBy { device: by.into(), name: format!("{by} name") }),
    };
    let computers = [computer("laptop", "desktop"), computer("studio", "phone"), computer("workstation", "desktop")];
    let said = |computers: &[ActingHost], spares| leaving("org-alpha", Link::Connected, &mine, computers, spares);
    let usual = said(&[], true);
    assert_eq!(said(&computers, true), format!("{usual} What you allowed here stays signed in: laptop, workstation."));
    assert_eq!(said(&computers[1..2], true), usual, "it was allowed elsewhere");
    for computers in [&computers[..], &[]] {
        assert_eq!(said(computers, false), format!("{usual} Computers that you allowed here are signed out too."));
    }
    let waiting = [device("desktop", "app", true, false), device("phone", "app", false, true)];
    let gone = leaving("org-alpha", Link::Connected, &waiting, &computers, true);
    assert_eq!(gone, format!("{usual} What you allowed here is signed out too: laptop, workstation."), "nobody let this one in");
}

// ---- one profile in all of them

/// Asked before the sign-in ends here: after that nothing brings back what was
/// written and not sent.
#[test]
fn signing_out_says_what_goes_from_this_computer() {
    let devices = [device("dev_a", "app", true, true), device("dev_laptop", "host", false, true)];
    let host = |by| ActingHost { id: "hst_laptop".into(), name: "Laptop".into(), for_owner: true, managed: false, let_in_by: Some(by) };
    let by_here = [host(LetInBy { device: "dev_a".into(), name: "Desktop".into() })];
    let gone = "Your direct messages and drafts are removed from this computer.";
    assert_eq!(signing_out(true, &[], &[], true), gone);
    assert_eq!(signing_out(false, &[], &[], true), "", "an organization without direct messages has nothing to add");
    let both = signing_out(true, &devices, &by_here, true);
    assert!(both.starts_with(&format!("{gone} ")) && both.len() > gone.len() + 1, "and what becomes of the computers: {both}");
    assert_eq!(signing_out(false, &devices, &by_here, true), both[gone.len() + 1..]);
}

#[test]
fn every_organization_has_a_result_of_its_own() {
    let said = |account: Account| outcome("org-beta", &account);
    assert_eq!(said(Account::default()), Outcome { text: "Saved in org-beta.".into(), failed: false });
    assert_eq!(said(Account { saving: true, ..Account::default() }).text, "Saving in org-beta…");
    assert_eq!(said(Account { upload: Some((1, 2)), ..Account::default() }).text, "Saving in org-beta…");
    let refused = said(Account { problem: Some("A name has 1 to 80 visible characters.".into()), ..Account::default() });
    assert_eq!(refused, Outcome { text: "org-beta: A name has 1 to 80 visible characters.".into(), failed: true });
    let picture = said(Account { picture_problem: Some("Choose a JPEG, PNG or WebP picture.".into()), ..Account::default() });
    assert_eq!((picture.text.as_str(), picture.failed), ("org-beta: Choose a JPEG, PNG or WebP picture.", true));
    let half = said(Account { saving: true, picture_problem: Some("No.".into()), ..Account::default() });
    assert!(!half.failed, "it is not over yet");
}

// ---- devices

fn device(id: &str, kind: &str, current: bool, approved: bool) -> OrgDevice {
    OrgDevice {
        id: id.into(),
        name: format!("{id} name"),
        kind: kind.into(),
        current,
        approved,
        private_from_ms: approved.then_some(0),
        created_at: 1_767_225_600_000,
    }
}

/// The organization refuses it while there is a device that could say yes.
#[test]
fn starting_without_the_older_messages_needs_there_to_be_no_other_device() {
    let waiting = device("desktop", "app", true, false);
    assert!(starts_fresh(std::slice::from_ref(&waiting)));
    assert!(starts_fresh(&[waiting.clone(), device("tablet", "app", false, false), device("workstation", "host", false, true)]));
    assert!(!starts_fresh(&[waiting.clone(), device("phone", "app", false, true)]));
    assert!(!starts_fresh(&[device("desktop", "app", true, true)]), "it reads everything already");
    assert!(!starts_fresh(&[]), "nothing was heard yet");
}

#[test]
fn a_computer_that_waits_is_told_what_helps() {
    let desktop = device("desktop", "app", true, false);
    assert_eq!(waiting(&[desktop.clone(), device("phone", "app", false, true)]), "Allow this computer on another of your devices to see your direct messages.");
    let alone = waiting(&[desktop]);
    assert!(alone.contains("without the older messages"), "{alone}");
}
