//! The person's devices and computers in an organization, and what is said
//! before one of them is signed out.

use clarp_core::org_client::{ActingHost, LetInBy, OrgDevice};
use clarp_engine::people::SignOut;
use clarp_presenter::people::{OwnDevice, own_devices};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// `day`: how many days after the first one somebody signed in on it.
fn device(name: &str, kind: &str, day: i64) -> OrgDevice {
    OrgDevice {
        id: format!("dev_{name}"),
        name: format!("alice {name}"),
        kind: kind.into(),
        current: name == "desktop",
        approved: true,
        private_from_ms: Some(0),
        created_at: 1_767_225_600_000 + day * DAY,
    }
}

fn computer(name: &str, by: Option<&str>) -> ActingHost {
    let let_in_by = by.map(|by| LetInBy { device: format!("dev_{by}"), name: format!("alice {by}") });
    ActingHost { id: format!("hst_{name}"), name: name.into(), managed: false, for_owner: true, let_in_by }
}

fn mine() -> Vec<OrgDevice> {
    vec![device("phone", "app", 0), device("desktop", "app", 1), device("tablet", "app", 2)]
}

fn rows(devices: &[OrgDevice], computers: &[ActingHost]) -> Vec<OwnDevice> {
    own_devices("org-alpha", devices, computers, true)
}

fn row(rows: &[OwnDevice], name: &str) -> OwnDevice {
    rows.iter().find(|row| row.name == name).unwrap_or_else(|| panic!("{name}: {rows:?}")).clone()
}

#[test]
fn the_one_at_hand_comes_first_and_then_the_newest() {
    let listed = rows(&mine(), &[computer("laptop", Some("phone")), computer("workstation", None)]);
    let names: Vec<_> = listed.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["alice desktop", "alice tablet", "alice phone", "laptop", "workstation"]);
    assert_eq!(listed.iter().map(|row| row.current).collect::<Vec<_>>(), [true, false, false, false, false]);
    assert_eq!(listed[0].note, "This computer");
    assert!(listed[1].note.starts_with("Signed in ") && listed[1].note != listed[2].note, "{:?}", listed[1].note);
    assert_eq!(listed[3].note, "Runs your agents. Allowed on alice phone.");
    assert_eq!(listed[4].note, "Runs your agents");
    let ids: std::collections::BTreeSet<_> = listed.iter().map(|row| &row.id).collect();
    assert_eq!(ids.len(), 5, "each is told from the others");
}

/// Whoever has a device that is gone could have allowed a computer on it.
#[test]
fn what_goes_with_a_stolen_device_is_named_first() {
    let listed = rows(&mine(), &[computer("laptop", Some("phone")), computer("studio", Some("phone")), computer("workstation", Some("desktop"))]);
    let phone = row(&listed, "alice phone");
    assert_eq!(phone.question, "Sign out alice phone? If it’s lost or stolen, what was allowed on it is signed out too: laptop, studio.");
    assert!(phone.can_be_stolen);
    assert_eq!(phone.sign_out(false), SignOut::Device { id: "dev_phone".into(), stolen: false });
    assert_eq!(phone.sign_out(true), SignOut::Device { id: "dev_phone".into(), stolen: true });
    let tablet = row(&listed, "alice tablet");
    assert_eq!((tablet.question.as_str(), tablet.can_be_stolen), ("Sign out alice tablet?", true), "there is nothing to name");

    let unknown = row(&rows(&mine(), &[computer("laptop", None)]), "alice phone");
    assert_eq!(unknown.question, "Sign out alice phone? Nobody knows where these were allowed, so they stay signed in: laptop.");
}

/// A computer allows itself, on a device of its own that is no app. And on one
/// that nobody let in, a stranger with a copied code could have allowed one.
#[test]
fn some_devices_take_along_what_was_allowed_on_them_each_time() {
    let stranger = OrgDevice { approved: false, private_from_ms: None, ..device("tablet", "app", 2) };
    let devices = [device("desktop", "app", 1), stranger, device("studio", "unknown", 3)];
    let listed = rows(&devices, &[computer("laptop", Some("tablet")), computer("shed", Some("studio")), computer("workstation", None)]);
    for (name, along) in [("tablet", "laptop"), ("studio", "shed")] {
        let row = row(&listed, &format!("alice {name}"));
        let question = format!(
            "Sign out alice {name}? What was allowed on it is signed out too: {along}. Nobody knows where these were allowed, so they stay signed in: workstation."
        );
        assert_eq!((row.question.as_str(), row.can_be_stolen), (question.as_str(), false), "either answer would do the same");
        for said in [false, true] {
            assert_eq!(row.sign_out(said), SignOut::Device { id: format!("dev_{name}"), stolen: false });
        }
    }
    assert_eq!(rows(&devices, &[])[1].question, "Sign out alice studio?", "there is nothing to name");
}

/// It takes every computer along, and cannot be told of a stolen one.
#[test]
fn an_older_organization_signs_the_computers_out_too() {
    let listed = own_devices("org-alpha", &mine(), &[computer("laptop", Some("phone"))], false);
    assert_eq!(listed.len(), 3, "it does not say where they were allowed");
    let phone = row(&listed, "alice phone");
    assert_eq!((phone.question.as_str(), phone.can_be_stolen), ("Sign out alice phone? Computers that were allowed on it are signed out too.", false));
}

#[test]
fn a_computer_is_signed_out_by_itself() {
    let laptop = row(&rows(&mine(), &[computer("laptop", Some("phone"))]), "laptop");
    assert_eq!(laptop.question, "Sign out laptop? This signs the computer out of org-alpha completely. To use it there again, connect it again.");
    assert!(!laptop.can_be_stolen);
    assert_eq!(laptop.sign_out(false), SignOut::Computer("hst_laptop".into()));
    let run_there = ActingHost { managed: true, ..computer("shop", None) };
    assert_eq!(rows(&mine(), &[run_there]).len(), 3, "the organization signs its own ones out");
    let nameless = ActingHost { name: String::new(), ..computer("old", None) };
    let old = rows(&mine(), &[nameless]).remove(3);
    assert!(old.name == "Without a name" && old.question.starts_with("Sign it out? "), "{old:?}");
}

/// It is signed in twice: as a device of the person's, and as the computer.
/// Both have to end, or it would come back by itself.
#[test]
fn a_computer_that_joined_by_itself_is_listed_once() {
    let devices = [device("desktop", "app", 0), device("workstation", "host", 1)];
    let listed = rows(&devices, &[computer("workstation", Some("workstation")), computer("laptop", Some("workstation"))]);
    assert_eq!(listed.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["alice desktop", "workstation", "laptop"]);
    let own = row(&listed, "workstation");
    assert_eq!(own.sign_out(false), SignOut::Device { id: "dev_workstation".into(), stolen: false }, "the organization ends the other one with it");
    assert_eq!(own.note, "Runs your agents");
    assert_eq!(own.question, "Sign out workstation? This signs the computer out of org-alpha completely. To use it there again, connect it again. What was allowed on it is signed out too: laptop.");
    assert_eq!(row(&listed, "laptop").sign_out(false), SignOut::Computer("hst_laptop".into()));
    let older = own_devices("org-alpha", &devices, &[], false);
    assert_eq!(older[1].note, "Runs your agents", "there it is known as a device alone");
}

#[test]
fn a_new_device_waits_and_can_be_sent_away() {
    let tablet = OrgDevice { approved: false, private_from_ms: None, ..device("tablet", "app", 2) };
    let listed = rows(&[device("desktop", "app", 1), tablet.clone()], &[]);
    assert!(listed[1].waits && !listed[0].waits);
    assert!(listed[1].note.starts_with("Signed in "), "and since when: {:?}", listed[1].note);
    let waiting = OrgDevice { approved: false, private_from_ms: None, ..device("desktop", "app", 1) };
    assert!(rows(&[waiting, tablet, device("phone", "app", 0)], &[]).is_empty(), "one that has to wait itself decides nothing");
    let host = OrgDevice { approved: false, private_from_ms: None, ..device("workstation", "host", 2) };
    assert!(!rows(&[device("desktop", "app", 1), host], &[])[1].waits, "a computer that only runs agents is let into a chat with one of them");
}
