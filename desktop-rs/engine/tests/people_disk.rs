//! A computer that cannot write, because its disk is full. Nothing is taken
//! from the person that would be lost with the app, and they hear of it.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::path::{Path, PathBuf};
use std::time::Duration;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::people::Place;
use clarp_engine::people::{Link, NewFile, People, PeopleChange};
use common::Host;
use desk::{Desk, connection, everything_in, on_server, org, rows, say, words};
use serde_json::json;

const MESSAGES: &str = "/v1/rooms/room_alice_bob/messages";

/// Where alice's account in org-alpha is kept.
fn place(org: &Host, folder: &Path) -> Place {
    Place::new(folder, &connection(org, "org-alpha").key(), &UserId::new("usr_alice").unwrap())
}

/// Nothing can be written to this file, whoever tries.
fn blocked(file: PathBuf) -> PathBuf {
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    file
}

fn mended(file: &Path) {
    std::fs::remove_dir_all(file).unwrap();
}

fn file(folder: &Path, name: &str, content: &str) -> NewFile {
    let path = folder.join(name);
    std::fs::write(&path, content).unwrap();
    NewFile { path, name: name.into(), content_type: "text/plain".into() }
}

fn attached(people: &People, chat: &ChatKey) -> Vec<String> {
    people.attached(chat).map(|file| file.name.clone()).collect()
}

fn ready(people: &People, chat: &ChatKey) -> bool {
    people.attached(chat).next().is_some() && people.attached(chat).all(|file| !file.copying)
}

fn why(desk: &Desk) -> Vec<String> {
    let whys = desk.changes.iter().filter_map(|change| match change {
        PeopleChange::NotDone(why) => Some(why.clone()),
        _ => None,
    });
    whys.collect()
}

fn away(org: &Host, desk: &mut Desk) {
    org.control("/__control/offline", json!({}));
    desk.until("the connection is gone", |people| people.organizations()[0].link == Link::Offline);
    desk.people.flush();
}

/// The words leave the composer for good when a message is taken.
#[test]
fn a_message_that_would_wait_is_only_taken_once_it_is_written_down() {
    let org = org("disk-waits", &[]);
    say(&org, "bob", "Are you there?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "as they were"));
    desk.until("it is kept", |people| ready(people, &bob));
    away(&org, &mut desk);
    let outbox = blocked(place(&org, &desk.folder).outbox());

    assert!(!desk.people.send_draft(&bob, "On my way") && !desk.people.send(&bob, "On my way", Vec::new()));
    assert_eq!(words(&desk.people, &bob), ["Are you there?"]);
    assert_eq!(attached(&desk.people, &bob), ["notes.txt"], "all of it stays with the person");
    desk.pump();
    assert_eq!(why(&desk).len(), 1, "{:?}", why(&desk));
    assert!(why(&desk)[0].contains("couldn’t save"), "{:?}", why(&desk));

    mended(&outbox);
    assert!(desk.people.send_draft(&bob, "On my way"));
    let kept = std::fs::read_to_string(&outbox).expect("before it was taken");
    assert!(kept.contains("On my way") && kept.contains("notes.txt"), "{kept}");
    let folder = desk.folder.clone();
    // The app is gone without having closed.
    drop(desk);
    org.control("/__control/online", json!({}));
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("bob has it, once", |_| on_server(&org, "bob").len() == 2);
    desk.settle(Duration::from_millis(300));
    assert_eq!(on_server(&org, "bob"), ["Are you there?", "On my way"]);
    assert!(attached(&desk.people, &bob).is_empty());
}

/// A full disk keeps nobody from talking. What could not be written yet is
/// written when there is room.
#[test]
fn what_goes_at_once_needs_no_disk_and_the_person_hears_what_is_at_stake() {
    let org = org("disk-goes", &[]);
    say(&org, "bob", "Are you there?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.flush();
    let outbox = blocked(place(&org, &desk.folder).outbox());
    assert!(desk.people.send(&bob, "One", Vec::new()));
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);

    org.control("/__control/hold", json!({"path": format!("POST {MESSAGES}")}));
    desk.changes.clear();
    assert!(desk.people.send(&bob, "Two", Vec::new()));
    desk.until("bob's organization is asked", |_| org.requests("POST", MESSAGES).len() == 2);
    desk.settle(Duration::from_millis(300));
    assert!(why(&desk).len() <= 1, "not for each try: {:?}", why(&desk));
    mended(&outbox);
    desk.people.flush();
    let kept = std::fs::read_to_string(&outbox).expect("there is room again");
    assert!(kept.contains("Two"), "{kept}");
    org.control("/__control/release", json!({}));
    desk.until("it is there, too", |people| rows(people, &bob).iter().all(|row| !row.pending));
    assert_eq!(on_server(&org, "bob"), ["Are you there?", "One", "Two"]);
}

#[test]
fn what_could_not_be_written_is_said_once_and_tried_again() {
    let org = org("disk-again", &[]);
    say(&org, "bob", "Are you there?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.flush();
    desk.pump();
    desk.changes.clear();
    let outbox = blocked(place(&org, &desk.folder).outbox());
    org.control("/__control/hold", json!({"path": format!("POST {MESSAGES}")}));
    assert!(desk.people.send(&bob, "One", Vec::new()));
    desk.until("the person is told", |_| org.requests("POST", MESSAGES).len() == 1);
    desk.settle(Duration::from_millis(300));
    assert_eq!(why(&desk).len(), 1, "{:?}", why(&desk));
    assert!(why(&desk)[0].contains("can’t save"), "{:?}", why(&desk));
    mended(&outbox);
    desk.until("it is written by itself", |_| std::fs::read_to_string(&outbox).is_ok_and(|kept| kept.contains("One")));
    assert_eq!(why(&desk).len(), 1, "nobody hears that it is well again");
}

/// Two files say where an attached one is. The app can end between them.
#[test]
fn a_file_that_went_with_its_message_does_not_wait_with_the_draft_again() {
    let org = org("disk-between", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "as they were"));
    desk.until("it is kept", |people| ready(people, &bob));
    away(&org, &mut desk);
    let (folder, waits) = (desk.folder.clone(), place(&org, &desk.folder).attached());
    let before = std::fs::read(&waits).unwrap();
    assert!(desk.people.send_draft(&bob, "Here"));
    desk.close();
    std::fs::write(&waits, &before).unwrap();

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.people.open(&bob);
    desk.until("what was saved", |people| words(people, &bob).len() == 2);
    assert!(attached(&desk.people, &bob).is_empty(), "it is with the message");
    org.control("/__control/online", json!({}));
    desk.until("it is there", |people| rows(people, &bob).iter().all(|row| !row.pending));
    desk.close();
    assert!(!everything_in(&folder).contains("as they were"));

    // It arrived, and what says that it waits was never written again.
    std::fs::write(&waits, &before).unwrap();
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.open("bob");
    assert!(attached(&desk.people, &bob).is_empty() && desk.people.can_send(&bob, "Thanks"));
    assert_eq!(on_server(&org, "bob"), ["Send me the notes", "Here"]);
}

/// What somebody has said aloud is nowhere else.
#[test]
fn a_recording_that_cannot_be_kept_yet_is_not_lost() {
    let org = org("disk-recording", &[]);
    say(&org, "bob", "Call me?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.flush();
    // No file of its own can be made for it.
    let home = place(&org, &desk.folder).folder().to_owned();
    let aside = home.with_extension("aside");
    std::fs::rename(&home, &aside).unwrap();
    std::fs::write(&home, "in the way").unwrap();
    assert!(desk.people.send_recording(&bob, "Voice message.wav", "audio/wav", b"RIFF what was said".to_vec()));
    desk.until("why it did not go", |people| rows(people, &bob).last().is_some_and(|row| row.delivery_failed));
    let refused = rows(&desk.people, &bob).last().unwrap().clone();
    assert!(refused.delivery_error.contains("couldn’t save"), "{}", refused.delivery_error);

    std::fs::remove_file(&home).unwrap();
    std::fs::rename(&aside, &home).unwrap();
    desk.people.retry(&bob, &refused.id);
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending && !rows(people, &bob)[1].delivery_failed);
    assert_eq!(org.requests("POST", "/v1/media").len(), 1);
    desk.close();
    assert!(!everything_in(&home).contains("what was said"), "nothing is left of it");
}
