//! What stands under a teammate's name.

use std::time::Duration;

use clarp_engine::people::Link;
use clarp_presenter::people::{Standing, status};

const LONG: Duration = Duration::from_secs(60);

fn bob() -> Standing<'static> {
    Standing {
        name: "bob",
        organization: "org-alpha",
        link: Link::Connected,
        since: LONG,
        waits: false,
        refused: None,
        active: true,
    }
}

#[test]
fn it_says_who_they_are_to_you() {
    let said = status(&bob());
    assert_eq!((said.text.as_str(), said.trouble), ("Team member, org-alpha", false));
}

/// A connection that comes back at once is not a problem to read about.
#[test]
fn a_connection_is_said_to_be_lost_only_after_a_while() {
    for link in [Link::Connecting, Link::Offline] {
        let brief = status(&Standing { link, since: Duration::from_secs(1), ..bob() });
        assert_eq!((brief.text.as_str(), brief.trouble), ("Team member, org-alpha", false), "{link:?}");
        let lost = status(&Standing { link, ..bob() });
        assert_eq!((lost.text.as_str(), lost.trouble), ("Can’t reach org-alpha. Messages are sent later.", true), "{link:?}");
    }
}

#[test]
fn what_the_person_can_do_something_about_is_said_at_once() {
    let now = Duration::ZERO;
    for (standing, text) in [
        (Standing { link: Link::SignedOut, since: now, ..bob() }, "Sign in to org-alpha again to send messages."),
        (Standing { link: Link::Outdated, since: now, ..bob() }, "org-alpha needs an update before you can write here."),
        (Standing { link: Link::Removed, since: now, ..bob() }, "You don’t belong to org-alpha any more."),
        (Standing { waits: true, since: now, ..bob() }, "Allow this computer on another of your devices."),
        (Standing { refused: Some("Your role in the organization does not allow this."), ..bob() },
            "Your role in the organization does not allow this."),
        (Standing { active: false, ..bob() }, "bob has left org-alpha."),
        (Standing { active: false, name: "", ..bob() }, "This person isn’t in the organization any more."),
    ] {
        let said = status(&standing);
        assert_eq!((said.text.as_str(), said.trouble), (text, true));
    }
}

/// Somebody who has left cannot be written to, however the connection is.
#[test]
fn having_left_is_said_before_a_lost_connection() {
    assert_eq!(status(&Standing { active: false, link: Link::Offline, ..bob() }).text, "bob has left org-alpha.");
}
