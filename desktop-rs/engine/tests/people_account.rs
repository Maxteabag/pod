//! Who one is in each organization, on which devices, and who else is there.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::ProfileChange;
use clarp_engine::people::{Link, NewFile, People, SignOut};
use desk::{Desk, connection, everything_in, on_server, org, rows, say, words};
use serde_json::json;

fn change(name: &str, bio: &str) -> ProfileChange {
    ProfileChange { name: Some(name.into()), bio: Some(bio.into()) }
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

#[test]
fn a_profile_is_saved_against_the_one_that_was_shown() {
    let org = org("account-profile", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("one's own profile", |people| people.organizations()[0].profile.is_some());
    desk.people.save_profile(&key, change("alice", "Release planning"));
    assert!(desk.people.organizations()[0].account.saving);
    desk.until("it is saved", |people| !people.organizations()[0].account.saving);
    let sent = org.requests("PATCH", "/v1/me");
    assert_eq!((sent.len(), sent[0]["if_match"].as_str()), (1, Some("\"1\"")));
    let mine = &desk.people.organizations()[0];
    assert_eq!(mine.profile.as_ref().unwrap().member.bio, "Release planning");
    assert!(mine.account.problem.is_none());

    // The phone was faster. Nothing is overwritten, and what it saved is shown.
    org.control("/__control/fail", json!({"method": "PATCH", "path": "/v1/me", "status": 412, "error": "stale_revision"}));
    desk.people.save_profile(&key, change("alice a.", "Mine"));
    desk.until("it is refused", |people| people.organizations()[0].account.problem.is_some());
    desk.settle(Duration::from_millis(200));
    assert_eq!(desk.people.organizations()[0].profile.as_ref().unwrap().member.bio, "Release planning");
    desk.people.save_profile(&key, change("alice a.", "Mine"));
    // The event about it can be faster than the answer.
    desk.until("the second time", |people| {
        let mine = &people.organizations()[0];
        !mine.account.saving && mine.profile.as_ref().unwrap().member.bio == "Mine"
    });
    assert!(desk.people.organizations()[0].account.problem.is_none());

    desk.people.save_profile(&key, change("  ", "Mine"));
    assert!(desk.people.organizations()[0].account.problem.is_some(), "a name is needed");
    assert_eq!(org.requests("PATCH", "/v1/me").len(), 3, "and nobody is asked about it");
}

/// The person wrote it before they could see what was saved on their phone.
#[test]
fn what_was_written_over_something_newer_is_refused_once() {
    let org = org("account-outrun", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("one's own profile", |people| people.organizations()[0].profile.is_some());
    let bio = |people: &People| people.organizations()[0].profile.as_ref().unwrap().member.bio.clone();
    let seen = desk.people.organizations()[0].profile.as_ref().unwrap().member.revision;
    desk.people.save_profile(&key, change("alice", "From the phone"));
    desk.until("the phone has saved", |people| !people.organizations()[0].account.saving && bio(people) == "From the phone");
    desk.people.save_profile_over(&key, change("alice", "Mine"), seen);
    desk.until("it is refused", |people| people.organizations()[0].account.problem.is_some());
    assert!(desk.people.organizations()[0].account.outrun, "the person knows why");
    assert_eq!(bio(&desk.people), "From the phone");
    desk.people.save_profile(&key, change("alice", "Mine"));
    desk.until("they meant it", |people| !people.organizations()[0].account.saving && bio(people) == "Mine");
    let account = &desk.people.organizations()[0].account;
    assert!(account.problem.is_none() && !account.outrun);
}

#[test]
fn a_picture_goes_up_with_progress_and_is_refused_in_words() {
    let org = org("account-picture", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("one's own profile", |people| people.organizations()[0].profile.is_some());
    let picture = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/fixtures/org/people-v1/avatar.png")).unwrap();
    org.control("/__control/hold", json!({"path": "/v1/me/avatar"}));
    desk.people.set_picture(&key, "image/png", picture.clone());
    let size = picture.len() as u64;
    desk.until("all of it is sent", |people| people.organizations()[0].account.upload == Some((size, size)));
    org.control("/__control/release", json!({}));
    // The event about it can be faster than the answer.
    desk.until("it is there", |people| {
        let mine = &people.organizations()[0];
        mine.account.upload.is_none() && mine.profile.as_ref().unwrap().member.picture.is_some()
    });
    assert!(desk.people.organizations()[0].account.picture_problem.is_none());

    desk.people.set_picture(&key, "image/png", b"no picture".to_vec());
    desk.until("it is refused", |people| people.organizations()[0].account.picture_problem.is_some());
    assert!(desk.people.organizations()[0].profile.as_ref().unwrap().member.picture.is_some(), "the old one stays");
    desk.people.remove_picture(&key);
    desk.until("it is gone", |people| people.organizations()[0].profile.as_ref().unwrap().member.picture.is_none());
    assert!(desk.people.organizations()[0].account.picture_problem.is_none());
}

#[test]
fn the_same_profile_for_every_organization_says_for_each_how_it_went() {
    let (alpha, beta) = (org("account-alpha", &[]), org("account-beta", &["--org", "org-beta"]));
    let mut desk = Desk::new(&alpha.dir.join("people"));
    let keys = [desk.join(connection(&alpha, "org-alpha")), desk.join(connection(&beta, "org-beta"))];
    desk.until("both profiles", |people| people.organizations().iter().all(|org| org.profile.is_some()));
    beta.control("/__control/fail", json!({"method": "PATCH", "path": "/v1/me", "status": 503}));
    for key in &keys {
        desk.people.save_profile(key, change("alice", "The same everywhere"));
    }
    desk.until("both have answered", |people| people.organizations().iter().all(|org| !org.account.saving));
    let [here, there] = desk.people.organizations() else { panic!("two organizations") };
    assert_eq!(here.profile.as_ref().unwrap().member.bio, "The same everywhere");
    assert!(here.account.problem.is_none() && there.account.problem.is_some());
    assert_eq!(there.profile.as_ref().unwrap().member.bio, "");
}

/// A new picture is a new revision of the profile, so it waits for the name.
#[test]
fn what_one_organization_has_of_the_person_is_given_to_all() {
    let (alpha, beta) = (org("account-all-alpha", &[]), org("account-all-beta", &["--org", "org-beta"]));
    let mut desk = Desk::new(&alpha.dir.join("people"));
    let (here, there) = (desk.join(connection(&alpha, "org-alpha")), desk.join(connection(&beta, "org-beta")));
    desk.until("both profiles", |people| people.organizations().iter().all(|org| org.profile.is_some()));
    beta.control("/__control/picture", json!({"user": "alice", "color": [58, 149, 205]}));
    let member = |people: &clarp_engine::people::People, key: &clarp_core::org_client::OrgKey| {
        people.organization(key).unwrap().profile.as_ref().unwrap().member.clone()
    };
    desk.until("a picture in org-beta", |people| member(people, &there).picture.is_some());

    desk.people.save_everywhere(&here, change("alice", "The same everywhere"));
    desk.until("both have it", |people| [&here, &there].iter().all(|key| member(people, key).bio == "The same everywhere"));
    desk.settle(Duration::from_millis(200));
    assert!(beta.requests("PUT", "/v1/me/avatar").is_empty() && member(&desk.people, &there).picture.is_some(), "there was none to give");

    let picture = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/fixtures/org/people-v1/avatar.png")).unwrap();
    desk.people.set_picture(&here, "image/png", picture.clone());
    let alice = user("alice");
    desk.until("a picture here", |people| people.picture(&here, &alice).is_some());
    desk.people.save_everywhere(&here, change("alice a.", "The same everywhere"));
    desk.until("it is there too", |people| people.picture(&there, &alice).is_some_and(|shown| *shown.bytes == *picture));
    // The organization tells of the picture before it answers.
    desk.until("both have answered", |people| people.organizations().iter().all(|org| !org.account.saving && org.account.upload.is_none()));
    for key in [&here, &there] {
        let org = desk.people.organization(key).unwrap();
        assert!(org.account.problem.is_none() && org.account.picture_problem.is_none(), "neither was in the way of the other");
        assert_eq!(member(&desk.people, key).name, "alice a.");
    }
    assert_eq!(alpha.requests("PUT", "/v1/me/avatar").len(), 1, "it was there already");
    assert_eq!(beta.requests("PUT", "/v1/me/avatar")[0]["type"], "image/png");

    // Where the name was refused, nothing else is tried.
    beta.control("/__control/fail", json!({"method": "PATCH", "path": "/v1/me", "status": 503}));
    desk.people.save_everywhere(&here, change("alice", "Once more"));
    desk.until("it is refused", |people| people.organization(&there).unwrap().account.problem.is_some());
    desk.settle(Duration::from_millis(200));
    assert_eq!((beta.requests("PUT", "/v1/me/avatar").len(), member(&desk.people, &here).bio.as_str()), (1, "Once more"));
}

/// The picture before the one that is on its way is given to nobody.
#[test]
fn a_picture_that_is_being_replaced_goes_nowhere_else() {
    let (alpha, beta) = (org("account-replaced-alpha", &[]), org("account-replaced-beta", &["--org", "org-beta"]));
    let mut desk = Desk::new(&alpha.dir.join("people"));
    let (here, there) = (desk.join(connection(&alpha, "org-alpha")), desk.join(connection(&beta, "org-beta")));
    desk.until("both profiles", |people| people.organizations().iter().all(|org| org.profile.is_some()));
    let alice = user("alice");
    alpha.control("/__control/picture", json!({"user": "alice", "color": [58, 149, 205]}));
    desk.until("the first picture", |people| people.picture(&here, &alice).is_some());

    alpha.control("/__control/hold", json!({"path": "/v1/me/avatar"}));
    let picture = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/fixtures/org/people-v1/avatar.png")).unwrap();
    desk.people.set_picture(&here, "image/png", picture.clone());
    desk.people.save_everywhere(&here, change("alice", "The same everywhere"));
    desk.until("org-beta has the words", |people| {
        let mine = people.organization(&there).unwrap();
        !mine.account.saving && mine.profile.as_ref().unwrap().member.bio == "The same everywhere"
    });
    desk.settle(Duration::from_millis(200));
    assert!(beta.requests("PUT", "/v1/me/avatar").is_empty(), "the old picture stays where it is");
    assert!(desk.people.organization(&there).unwrap().account.picture_problem.is_some(), "and the person is told to wait");

    alpha.control("/__control/release", json!({}));
    desk.until("the new one", |people| people.picture(&here, &alice).is_some_and(|shown| *shown.bytes == *picture));
    desk.until("everything is answered", |people| people.organizations().iter().all(|org| !org.account.saving && org.account.upload.is_none()));
    desk.people.save_everywhere(&here, change("alice", "The same everywhere"));
    desk.until("it is there too", |people| people.picture(&there, &alice).is_some_and(|shown| *shown.bytes == *picture));
    assert_eq!(beta.requests("PUT", "/v1/me/avatar").len(), 1);
}

#[test]
fn a_new_computer_waits_until_it_is_allowed() {
    let org = org("account-waits", &[]);
    say(&org, "bob", "For alice alone");
    org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": null}}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("it says so", |people| people.organizations()[0].waits);
    assert!(desk.people.chats().is_empty());
    assert_eq!(desk.people.organizations()[0].link, Link::Connected, "everything else works");
    let bob = desk.chat("bob");
    assert!(!desk.people.send(&bob, "Hello", Vec::new()));

    // Another device of alice's is there to allow it, so it cannot begin anew.
    desk.people.start_fresh(&key);
    desk.until("it is refused", |people| people.organizations()[0].account.device_problem.is_some());
    org.control("/__control/forget_device", json!({"id": "dev_phone"}));
    desk.people.start_fresh(&key);
    desk.until("it may read", |people| !people.organizations()[0].waits && people.organizations()[0].account.device_problem.is_none());
    desk.until("the list", |people| people.chats().len() == 1);
}

/// Nothing of an organization stays on the computer of somebody it took out,
/// and what they said in another one does.
#[test]
fn an_organization_that_takes_the_person_out_takes_its_chats_along() {
    let (alpha, beta) = (org("account-removed", &[]), org("account-removed-beta", &["--org", "org-beta"]));
    say(&alpha, "bob", "The plan for Friday");
    say(&beta, "bob", "Lunch at noon");
    let mut desk = Desk::new(&alpha.dir.join("people"));
    let key = desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    let (bob, other) = (desk.chat("bob"), desk.chat_in("org-beta", "bob"));
    desk.until("both chats", |people| people.chats().len() == 2);
    desk.people.open(&bob);
    desk.people.open(&other);
    desk.until("what was said", |people| words(people, &bob).len() == 1 && words(people, &other).len() == 1);
    desk.until("one's own profile", |people| people.organization(&key).unwrap().profile.is_some());

    alpha.control("/__control/dismiss", json!({}));
    desk.people.save_profile(&key, change("alice", "Still here?"));
    desk.until("it is known", |people| people.organization(&key).unwrap().link == Link::Removed);
    assert!(words(&desk.people, &bob).is_empty());
    assert_eq!(desk.people.chats().iter().map(|row| row.chat.clone()).collect::<Vec<_>>(), std::slice::from_ref(&other));
    assert!(!desk.people.send(&bob, "Hello?", Vec::new()), "nobody would get it");
    // The stream ends too, which is no other matter.
    desk.settle(Duration::from_millis(300));
    assert_eq!(desk.people.organization(&key).unwrap().link, Link::Removed);
    let folder = desk.folder.clone();
    desk.close();
    let kept = everything_in(&folder);
    assert!(!kept.contains("Friday") && kept.contains("Lunch at noon"), "{kept}");

    // The next start only learns it from the window, which has no session.
    let mut desk = Desk::new(&folder);
    desk.removed.push(key.clone());
    desk.join(clarp_core::org_client::OrgConnection { access_token: String::new(), ..connection(&alpha, "org-alpha") });
    assert_eq!(desk.people.organization(&key).unwrap().link, Link::Removed);
    desk.removed.clear();
    desk.join(connection(&beta, "org-beta"));
    desk.tell();
    assert_eq!(desk.people.organization(&key).unwrap().link, Link::Removed, "signed out is not news about it");
}

#[test]
fn what_was_saved_goes_when_the_window_says_that_the_person_was_taken_out() {
    let org = org("account-removed-later", &[]);
    say(&org, "bob", "The plan for Friday");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("what was said", |people| words(people, &bob).len() == 1);
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("Friday"));

    let mut desk = Desk::new(&folder);
    let gone = connection(&org, "org-alpha");
    desk.removed.push(gone.key());
    desk.join(clarp_core::org_client::OrgConnection { access_token: String::new(), ..gone });
    desk.settle(Duration::from_millis(300));
    assert!(desk.people.chats().is_empty());
    desk.close();
    assert!(!everything_in(&folder).contains("Friday"));
}

#[test]
fn another_device_of_mine_can_be_allowed_from_here() {
    let org = org("account-devices", &[]);
    org.control("/__control/device", json!({"id": "dev_tablet", "name": "alice tablet"}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("it is seen", |people| people.organizations()[0].devices.iter().any(|device| device.waits()));
    desk.people.approve_device(&key, "dev_tablet");
    desk.until("it is allowed", |people| people.organizations()[0].devices.iter().all(|device| !device.waits()));
    assert_eq!(org.requests("POST", "/v1/me/devices/dev_tablet/approve").len(), 1);
}

/// A phone that is given away leaves the computers alone that were allowed on
/// it. Whoever stole one could have allowed them.
#[test]
fn a_device_takes_its_computers_along_only_when_it_is_stolen() {
    let org = org("account-sign-out", &[]);
    org.control("/__control/own", json!({}));
    org.control("/__control/device", json!({"id": "dev_tablet", "name": "alice tablet", "set": {"private_from_ms": 0}}));
    org.control("/__control/host", json!({"host_id": "hst_laptop", "name": "laptop", "let_in_by": "dev_tablet"}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    let devices = |people: &People| people.organizations()[0].devices.iter().map(|device| device.id.clone()).collect::<Vec<_>>();
    let computers = |people: &People| people.acting_hosts(&key).into_iter().map(|host| host.id).collect::<Vec<_>>();
    desk.until("all of them are known", |people| devices(people).len() == 3 && computers(people) == ["hst_alice", "hst_laptop"]);

    desk.people.sign_out(&key, SignOut::Device { id: "dev_phone".into(), stolen: false });
    desk.until("the phone is out", |people| devices(people) == ["dev_desktop", "dev_tablet"]);
    desk.settle(Duration::from_millis(200));
    assert_eq!(computers(&desk.people), ["hst_alice", "hst_laptop"], "what was allowed on it stays");

    desk.people.sign_out(&key, SignOut::Device { id: "dev_tablet".into(), stolen: true });
    desk.until("the tablet and its laptop", |people| devices(people) == ["dev_desktop"] && computers(people) == ["hst_alice"]);
    desk.people.sign_out(&key, SignOut::Computer("hst_alice".into()));
    desk.until("and the last one by itself", |people| computers(people).is_empty());
    let asked = |path: &str| org.requests("DELETE", path).iter().map(|asked| asked["query"].clone()).collect::<Vec<_>>();
    assert_eq!(asked("/v1/devices/dev_phone"), [json!({})]);
    assert_eq!(asked("/v1/devices/dev_tablet"), [json!({"stolen": "true"})]);
    assert_eq!(asked("/v1/me/hosts/hst_alice").len(), 1);

    let before = org.requests("GET", "/v1/me/hosts").len();
    desk.people.look_at_account(&key);
    desk.until("whoever opens the page sees the ones of today", |_| org.requests("GET", "/v1/me/hosts").len() > before);
}

/// An organization that does not know the word takes every computer along. It
/// is not told something it would pass over.
#[test]
fn an_older_organization_is_not_told_that_a_device_is_stolen() {
    let org = org("account-sign-out-older", &[]);
    org.control("/__control/capabilities", json!({"without": ["stolen_devices"]}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the phone is known", |people| people.organizations()[0].devices.len() == 2);
    desk.people.sign_out(&key, SignOut::Device { id: "dev_phone".into(), stolen: true });
    desk.until("it is out", |people| people.organizations()[0].devices.len() == 1);
    assert_eq!(org.requests("DELETE", "/v1/devices/dev_phone")[0]["query"], json!({}));
}

#[test]
fn what_cannot_be_signed_out_says_why() {
    let org = org("account-sign-out-refused", &[]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the phone is known", |people| people.organizations()[0].devices.len() == 2);
    let phone = || SignOut::Device { id: "dev_phone".into(), stolen: false };
    let problem = |people: &People| people.organizations()[0].account.device_problem.clone();
    org.control("/__control/fail", json!({"method": "DELETE", "path": "/v1/devices/dev_phone", "status": 503, "error": "unavailable"}));
    desk.people.sign_out(&key, phone());
    desk.until("it is still there", |people| problem(people).is_some());
    assert_eq!(desk.people.organizations()[0].devices.len(), 2);

    // Somebody else was faster, and it is out all the same.
    org.control("/__control/forget_device", json!({"id": "dev_phone"}));
    desk.people.sign_out(&key, phone());
    desk.until("it is gone", |people| people.organizations()[0].devices.len() == 1);
    desk.settle(Duration::from_millis(200));
    assert_eq!(problem(&desk.people), None);
}

#[test]
fn people_are_looked_up_page_by_page_in_every_organization() {
    let (alpha, beta) = (org("lookup-alpha", &["--members", "120"]), org("lookup-beta", &["--org", "org-beta"]));
    let mut desk = Desk::new(&alpha.dir.join("people"));
    desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    desk.until("both are there", |people| people.organizations().iter().all(|org| org.link == Link::Connected));
    desk.people.look_up("");
    desk.until("the first page", |people| !people.found().loading);
    let names = |desk: &Desk| desk.people.found().people.iter().map(|found| found.member.name.clone()).collect::<Vec<_>>();
    assert!(!names(&desk).contains(&"alice".to_owned()), "not oneself");
    assert_eq!(names(&desk).iter().filter(|name| *name == "bob").count(), 2, "one in each");
    while desk.people.found().more {
        desk.people.look_further();
        desk.until("the next page", |people| !people.found().loading);
    }
    assert_eq!(names(&desk).len(), 120 + 2 + 2, "everybody but guests and oneself");

    desk.people.look_up("BOB");
    desk.until("the two of that name", |people| !people.found().loading && people.found().people.len() == 2);
    let chats: Vec<ChatKey> = desk.people.found().people.iter().map(|found| found.chat.clone()).collect();
    assert_eq!(chats, [desk.chat_in("org-alpha", "bob"), desk.chat_in("org-beta", "bob")]);

    // An answer to an earlier question is no answer to this one.
    alpha.control("/__control/hold", json!({"path": "/v1/members"}));
    desk.people.look_up("carol");
    desk.people.look_up("bob");
    alpha.control("/__control/release", json!({}));
    desk.until("the last question's", |people| !people.found().loading);
    desk.settle(Duration::from_millis(200));
    assert_eq!(names(&desk), ["bob", "bob"]);
}

/// Whom somebody looks for in one organization is nothing for the others to read.
#[test]
fn one_organization_alone_is_asked_who_is_there() {
    let (alpha, beta) = (org("lookup-one-alpha", &["--members", "120"]), org("lookup-one-beta", &["--org", "org-beta"]));
    let mut desk = Desk::new(&alpha.dir.join("people"));
    desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    desk.until("both are there", |people| people.organizations().iter().all(|org| org.link == Link::Connected));
    let key = connection(&alpha, "org-alpha").key();
    let asked = |org: &common::Host| org.requests("GET", "/v1/members").len();
    let before = (asked(&alpha), asked(&beta));

    desk.people.look_up_in(&key, "");
    desk.until("the first page", |people| !people.found().loading);
    assert!(desk.people.found().more && desk.people.found().only.as_ref() == Some(&key));
    desk.people.look_further();
    desk.until("the next page", |people| !people.found().loading);
    desk.people.look_up_in(&key, "bob");
    desk.until("who is called so", |people| !people.found().loading);
    desk.settle(Duration::from_millis(200));
    let chats = |desk: &Desk| desk.people.found().people.iter().map(|found| found.chat.clone()).collect::<Vec<_>>();
    assert_eq!(chats(&desk), [desk.chat_in("org-alpha", "bob")]);
    assert_eq!((asked(&alpha), asked(&beta)), (before.0 + 3, before.1), "the other organization hears nothing of it");

    // New chat looks everywhere, as before.
    desk.people.look_up("bob");
    desk.until("the one in each", |people| !people.found().loading && people.found().people.len() == 2);
    assert_eq!(chats(&desk), [desk.chat_in("org-alpha", "bob"), desk.chat_in("org-beta", "bob")]);
    assert_eq!((asked(&beta), desk.people.found().only.is_none()), (before.1 + 1, true));
}

/// A list that is filtered while one types would empty itself at every letter.
#[test]
fn who_was_found_stays_until_the_next_answer() {
    let org = org("lookup-stays", &["--members", "60"]);
    let mut desk = Desk::at(&org);
    desk.until("connected", |people| people.organizations()[0].link == Link::Connected);
    desk.people.look_up("");
    desk.until("the first page", |people| !people.found().loading);
    let first = desk.people.found().people.len();
    assert!(first > 40 && desk.people.found().more);

    org.control("/__control/hold", json!({"path": "/v1/members"}));
    desk.people.look_up("bob");
    let found = desk.people.found();
    assert!(found.loading && !found.more, "the pages of the earlier question are over");
    assert_eq!(found.people.len(), first);
    org.control("/__control/release", json!({}));
    desk.until("bob alone", |people| !people.found().loading);
    assert_eq!(desk.people.found().people.len(), 1);

    // The words of a message search are no names one could filter by.
    desk.people.search("bob");
    desk.until("an answer", |people| !people.hits().loading);
    assert!(desk.people.hits().messages.is_empty());
}

#[test]
fn a_picture_is_read_once_for_each_of_its_versions() {
    let org = org("people-pictures", &[]);
    org.control("/__control/picture", json!({"user": "bob", "color": [20, 120, 200]}));
    say(&org, "bob", "Hi");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the list", |people| people.chats().len() == 1);
    assert!(desk.people.picture(&key, &user("bob")).is_none(), "not yet");
    desk.until("it is there", |people| people.picture(&key, &user("bob")).is_some());
    let first = desk.people.picture(&key, &user("bob")).unwrap();
    assert!(first.bytes.starts_with(b"\x89PNG"));
    let folder = desk.folder.clone();
    desk.close();
    let read = || org.requests("GET", "/v1/members/usr_bob/avatar").len();
    assert_eq!(read(), 1);

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("from the disk", |people| people.picture(&key, &user("bob")).is_some());
    assert_eq!(read(), 1);
    org.control("/__control/picture", json!({"user": "bob", "color": [200, 40, 20]}));
    desk.until("the new one", |people| people.picture(&key, &user("bob")).is_some_and(|picture| picture.bytes != first.bytes));
    assert_eq!(read(), 2);
    desk.close();
    let pictures = everything_in(&folder).matches("picture-").count();
    assert_eq!(pictures, 1, "the old one is gone");
}

#[test]
fn a_file_goes_before_its_message_and_each_step_once() {
    let org = org("people-files", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let path = org.dir.join("notes.txt");
    std::fs::write(&path, "Release notes, version one").unwrap();
    org.control("/__control/fail", json!({"method": "POST", "path": "/v1/artifacts", "status": 503}));
    let file = NewFile { path: path.clone(), name: "notes.txt".into(), content_type: "text/plain".into() };
    assert!(desk.people.send(&bob, "Here they are", vec![file]));
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    let state = org.control_json("/__control/state", json!({}));
    assert_eq!(state["media"].as_array().unwrap().len(), 1, "the bytes went once");
    let message = &state["rooms"]["room_alice_bob"]["messages"][1];
    assert_eq!(message["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(state["artifacts"][0]["title"], "notes.txt");
    assert_eq!(state["artifacts"][0]["scope"], "room:room_alice_bob");
    let folder = desk.folder.clone();
    desk.close();
    assert!(!everything_in(&folder).contains("version one"), "no copy is left behind");
}

#[test]
fn what_was_attached_goes_even_when_the_file_changes_or_disappears() {
    let org = org("people-files-later", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/offline", json!({}));
    desk.until("offline", |people| people.organizations()[0].link == Link::Offline);
    let path = org.dir.join("notes.txt");
    std::fs::write(&path, "as they were").unwrap();
    let file = NewFile { path: path.clone(), name: "notes.txt".into(), content_type: "text/plain".into() };
    desk.people.send(&bob, "", vec![file]);
    assert_eq!(words(&desk.people, &bob), ["Send me the notes", "notes.txt"], "a file alone shows its name");
    let folder = desk.folder.clone();
    desk.close();
    std::fs::remove_file(&path).unwrap();

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    org.control("/__control/online", json!({}));
    desk.until("it is there", |_| on_server(&org, "bob").len() == 2);
    let uploads = org.requests("POST", "/v1/media");
    let sent = uploads.iter().find(|row| row["away"] == false).unwrap();
    assert_eq!(sent["bytes"], "as they were".len());
}

#[test]
fn a_file_the_organization_does_not_take_is_refused_before_it_is_sent() {
    let org = org("people-files-large", &[]);
    say(&org, "bob", "Send me the film");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let path = org.dir.join("film.mp4");
    std::fs::File::create(&path).unwrap().set_len(51 << 20).unwrap();
    let file = NewFile { path, name: "film.mp4".into(), content_type: "video/mp4".into() };
    desk.people.send(&bob, "Here it is", vec![file]);
    desk.until("it says so", |people| rows(people, &bob)[1].delivery_failed);
    assert!(org.requests("POST", "/v1/media").is_empty());
}

#[test]
fn messages_are_found_in_every_organization_newest_first() {
    let (alpha, beta) = (org("search-alpha", &[]), org("search-beta", &["--org", "org-beta"]));
    say(&alpha, "bob", "Ship on friday?");
    say(&beta, "carol", "Monday then?");
    say(&beta, "carol", "Friday it is");
    let mut desk = Desk::new(&alpha.dir.join("people"));
    desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    desk.until("both lists", |people| people.chats().len() == 2);
    desk.people.search("FRIDAY");
    desk.until("both answers", |people| !people.hits().loading);
    let hits = &desk.people.hits().messages;
    assert_eq!(hits.len(), 2);
    assert_eq!(hits.iter().map(|hit| (hit.chat.clone(), hit.name.as_str(), hit.message.body.as_str())).collect::<Vec<_>>(), [
        (desk.chat_in("org-beta", "carol"), "carol", "Friday it is"),
        (desk.chat_in("org-alpha", "bob"), "bob", "Ship on friday?"),
    ]);
}
