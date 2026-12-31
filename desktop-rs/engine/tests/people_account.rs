//! Who one is in each organization, on which devices, and who else is there.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::ProfileChange;
use clarp_engine::people::{Link, NewFile};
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
    desk.until("the second time", |people| people.organizations()[0].profile.as_ref().unwrap().member.bio == "Mine");
    assert!(desk.people.organizations()[0].account.problem.is_none());

    desk.people.save_profile(&key, change("  ", "Mine"));
    assert!(desk.people.organizations()[0].account.problem.is_some(), "a name is needed");
    assert_eq!(org.requests("PATCH", "/v1/me").len(), 3, "and nobody is asked about it");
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
    desk.until("it is there", |people| people.organizations()[0].profile.as_ref().unwrap().member.picture.is_some());
    assert_eq!(desk.people.organizations()[0].account.upload, None);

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

    // Another device of hers is there to allow it, so it cannot begin anew.
    desk.people.start_fresh(&key);
    desk.until("it is refused", |people| people.organizations()[0].account.device_problem.is_some());
    org.control("/__control/forget_device", json!({"id": "dev_phone"}));
    desk.people.start_fresh(&key);
    desk.until("it may read", |people| !people.organizations()[0].waits && people.organizations()[0].account.device_problem.is_none());
    desk.until("the list", |people| people.chats().len() == 1);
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
