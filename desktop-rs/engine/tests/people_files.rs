//! Files and artifacts in chats with teammates: what waits with a draft, and
//! what came with a message.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::path::Path;
use std::time::Duration;

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::{Link, NewFile, People, PeopleChange};
use desk::{Desk, connection, everything_in, on_server, org, rows, say};
use serde_json::json;

fn file(folder: &Path, name: &str, content: &str) -> NewFile {
    let path = folder.join(name);
    std::fs::write(&path, content).unwrap();
    NewFile { path, name: name.into(), content_type: "text/plain".into() }
}

fn attached(people: &People, chat: &ChatKey) -> Vec<String> {
    people.attached(chat).map(|file| file.name.clone()).collect()
}

fn ready(people: &People, chat: &ChatKey) -> bool {
    people.attached(chat).all(|file| !file.copying)
}

/// Copies of files that are to be sent, below `folder`.
fn copies(folder: &Path) -> usize {
    everything_in(folder).lines().filter(|line| line.contains("/file-")).filter(|line| line.starts_with('/')).count()
}

#[test]
fn what_is_attached_waits_with_its_chat_also_over_a_restart() {
    let org = org("attach-restart", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let (bob, carol) = (desk.open("bob"), desk.open("carol"));
    let notes = file(&org.dir, "notes.txt", "as they were");
    let path = notes.path.clone();
    desk.people.attach(&bob, notes).unwrap();
    let picture = desk.people.attach_bytes(&bob, "Pasted picture.png", "image/png", b"pasted picture".to_vec()).unwrap();
    assert_eq!(attached(&desk.people, &bob), ["notes.txt", "Pasted picture.png"], "at once");
    assert!(attached(&desk.people, &carol).is_empty());
    desk.until("both are kept", |people| ready(people, &bob));
    assert!(desk.changes.contains(&PeopleChange::Attached(bob.clone())));
    assert!(desk.people.can_send(&bob, ""), "files need no words");
    let folder = desk.folder.clone();
    desk.close();
    std::fs::remove_file(path).unwrap();

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("what waits", |people| attached(people, &bob).len() == 2);
    assert!(everything_in(&folder).contains("as they were") && everything_in(&folder).contains("pasted picture"));
    desk.people.detach(&bob, &picture);
    assert_eq!(attached(&desk.people, &bob), ["notes.txt"]);
    desk.close();
    assert!(!everything_in(&folder).contains("pasted picture"), "taken away, and its copy too");
    assert!(on_server(&org, "bob").len() == 1 && org.requests("POST", "/v1/media").is_empty(), "nothing goes before it is sent");
}

#[test]
fn a_message_takes_along_what_is_attached_and_leaves_no_copy() {
    let org = org("attach-send", &[]);
    say(&org, "bob", "Send me both");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "one.txt", "the first file"));
    desk.people.attach(&bob, file(&org.dir, "two.txt", "the second file"));
    assert!(!desk.people.can_send(&bob, "Both"), "they are still being copied");
    assert!(!desk.people.send_draft(&bob, "Both"));
    desk.until("both are kept", |people| ready(people, &bob));
    assert!(desk.people.send_draft(&bob, "Both"));
    assert!(attached(&desk.people, &bob).is_empty());
    desk.until("they are there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    let state = org.control_json("/__control/state", json!({}));
    assert_eq!(state["rooms"]["room_alice_bob"]["messages"][1]["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(state["artifacts"][1]["title"], "two.txt");
    let folder = desk.folder.clone();
    desk.close();
    assert_eq!(copies(&folder), 0);
}

/// The message goes on by itself, and the chat has the file once.
#[test]
fn a_file_whose_answer_got_lost_is_there_once() {
    let org = org("attach-lost", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "as they were"));
    desk.until("it is kept", |people| ready(people, &bob));
    org.control("/__control/fail", json!({"method": "POST", "path": "/v1/artifacts", "after": true}));
    assert!(desk.people.send_draft(&bob, "Here"));
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    assert_eq!(org.requests("POST", "/v1/artifacts").len(), 2, "it was asked for again");
    assert_eq!(org.control_json("/__control/state", json!({}))["artifacts"].as_array().unwrap().len(), 1);
}

#[test]
fn a_recording_goes_as_a_message_of_its_own() {
    let org = org("voice-message", &[]);
    say(&org, "bob", "Call me?");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "not sent yet"));
    desk.until("it is kept", |people| ready(people, &bob));
    org.control("/__control/offline", json!({}));
    desk.until("the connection is gone", |people| people.organizations()[0].link == Link::Offline);
    assert!(desk.people.send_recording(&bob, "Voice message.wav", "audio/wav", b"RIFF what was said".to_vec()));
    assert_eq!(rows(&desk.people, &bob).len(), 2, "at once");
    assert_eq!(attached(&desk.people, &bob), ["notes.txt"], "what waits with the draft still does");
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("RIFF what was said"), "it is not lost with the app");

    org.control("/__control/online", json!({}));
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.open("bob");
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    let state = org.control_json("/__control/state", json!({}));
    let message = &state["rooms"]["room_alice_bob"]["messages"][1];
    assert_eq!((message["body"].as_str(), message["artifacts"].as_array().map(Vec::len)), (Some("Voice message.wav"), Some(1)));
    assert_eq!(org.requests("POST", "/v1/media")[0]["type"], "audio/wav");
}

#[test]
fn a_file_that_cannot_be_sent_says_so_and_holds_its_message_back() {
    let org = org("attach-problem", &[]);
    say(&org, "bob", "Send me the film");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let film = org.dir.join("film.mp4");
    std::fs::File::create(&film).unwrap().set_len(51 << 20).unwrap();
    let missing = NewFile { path: org.dir.join("gone.txt"), name: "gone.txt".into(), content_type: "text/plain".into() };
    let gone = desk.people.attach(&bob, missing).unwrap();
    let large = desk.people.attach(&bob, NewFile { path: film, name: "film.mp4".into(), content_type: "video/mp4".into() }).unwrap();
    desk.until("both were looked at", |people| ready(people, &bob));
    let problems: Vec<_> = desk.people.attached(&bob).map(|file| file.problem.clone().unwrap()).collect();
    assert_eq!(problems[0], "Choose a readable, nonempty file");
    assert!(problems[1].contains("too large"), "{}", problems[1]);
    let told: Vec<_> = desk.changes.iter().filter_map(|change| if let PeopleChange::NotAttached(why) = change { Some(why.clone()) } else { None }).collect();
    assert_eq!(told, problems, "each is told once");
    assert!(!desk.people.can_send(&bob, "Here") && !desk.people.send_draft(&bob, "Here"));
    desk.people.detach(&bob, &gone);
    desk.people.detach(&bob, &large);
    assert!(desk.people.send_draft(&bob, "Here"));
    desk.until("it is there", |_| on_server(&org, "bob").len() == 2);
}

#[test]
fn a_full_organization_says_so_once_and_the_message_waits_for_the_person() {
    let org = org("attach-full", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    org.control("/__control/fail", json!({"method": "POST", "path": "/v1/media", "status": 507, "error": "disk_low"}));
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "as they were"));
    desk.until("it is kept", |people| ready(people, &bob));
    assert!(desk.people.send_draft(&bob, "Here"));
    desk.until("why it did not go", |people| rows(people, &bob).last().is_some_and(|row| row.delivery_failed));
    let refused = rows(&desk.people, &bob).last().unwrap().clone();
    assert!(refused.delivery_error.contains("storage is full"), "{}", refused.delivery_error);
    desk.settle(Duration::from_millis(1500));
    assert_eq!(org.requests("POST", "/v1/media").len(), 1, "it does not go over and over");

    desk.people.retry(&bob, &refused.id);
    desk.until("there is room again", |people| rows(people, &bob).iter().all(|row| !row.pending && !row.delivery_failed));
    assert_eq!(on_server(&org, "bob"), ["Send me the notes", "Here"]);
}

#[test]
fn a_copy_that_nothing_needs_any_more_is_removed() {
    let org = org("attach-orphan", &[]);
    say(&org, "bob", "Send me the notes");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.attach(&bob, file(&org.dir, "notes.txt", "needed"));
    desk.until("it is kept", |people| ready(people, &bob));
    let folder = desk.folder.clone();
    desk.close();
    let account = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    std::fs::write(account.join("file-left-behind"), "by an app that stopped in the middle").unwrap();
    std::fs::write(account.join("file-half.new"), "half of it").unwrap();

    let mut desk = Desk::new(&folder);
    let key = desk.join(connection(&org, "org-alpha"));
    desk.until("what waits", |people| attached(people, &bob).len() == 1);
    assert_eq!(copies(&folder), 1);
    desk.leave(&key);
    desk.close();
    assert_eq!(copies(&folder), 0, "all of it goes with the organization");
}

#[test]
fn what_came_with_a_message_has_its_name_also_without_a_connection() {
    let org = org("shelf", &[]);
    let make = |title: &str, scope: &str| {
        let made = org.control_json("/__control/artifact", json!({"title": title, "content": "# Notes", "content_type": "text/markdown", "scope": scope}));
        made["artifact_id"].as_str().unwrap().to_owned()
    };
    say(&org, "bob", "Hi");
    let (notes, plan) = (make("Release notes", "room:room_alice_bob"), make("Plan for everybody", "org"));
    org.control("/__control/say", json!({"from": "bob", "body": "Both are here", "artifacts": [notes, plan]}));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let titles = |people: &People| {
        let talk = people.talk(&bob).unwrap();
        talk.artifacts().filter_map(|(_, id)| people.artifact(&bob, id)).map(|artifact| artifact.title.clone()).collect::<Vec<_>>()
    };
    desk.until("what they are", |people| titles(people) == ["Release notes", "Plan for everybody"]);
    assert_eq!(org.requests("GET", &format!("/v1/artifacts/{plan}")).len(), 1, "only what the chat's own list does not have");
    assert_eq!(desk.people.shared(&bob).count(), 2);

    org.control("/__control/rename_artifact", json!({"id": notes, "title": "Release notes, final"}));
    desk.until("its new name", |people| titles(people)[0] == "Release notes, final");
    let folder = desk.folder.clone();
    desk.close();

    org.control("/__control/offline", json!({}));
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.people.open(&bob);
    desk.until("the saved names", |people| people.talk(&bob).is_some_and(|_| titles(people) == ["Release notes, final", "Plan for everybody"]));
    assert_ne!(desk.people.organizations()[0].link, Link::Connected);
}

#[test]
fn what_was_shared_in_a_chat_is_read_to_the_end() {
    let org = org("shelf-parts", &[]);
    say(&org, "bob", "Hi");
    org.control("/__control/limits", json!({"page": 2}));
    for title in ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"] {
        let made = org.control_json("/__control/artifact", json!({"title": title, "content": "# Notes", "content_type": "text/markdown", "scope": "room:room_alice_bob"}));
        org.control("/__control/say", json!({"from": "bob", "body": title, "artifacts": [made["artifact_id"]]}));
    }
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("all five are there", |people| people.shared(&bob).count() == 5);
    assert!(org.log().iter().all(|asked| !asked["path"].as_str().unwrap_or_default().starts_with("/v1/artifacts/")), "and none is asked for by itself");
}

#[test]
fn an_artifact_that_was_taken_away_is_known_to_be_gone() {
    let org = org("shelf-gone", &[]);
    say(&org, "bob", "Hi");
    let made = org.control_json("/__control/artifact", json!({"title": "Marker draft", "content": "x", "scope": "org"}));
    let id = made["artifact_id"].as_str().unwrap().to_owned();
    org.control("/__control/say", json!({"from": "bob", "body": "Look", "artifacts": [id]}));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("what it is", |people| people.artifact(&bob, &id).is_some());
    org.control("/__control/drop_artifact", json!({"id": id}));
    org.control("/__control/cut", json!({}));
    desk.until("that it is gone", |people| people.artifact(&bob, &id).is_none() && people.artifact_gone(&bob, &id));
    desk.settle(Duration::from_millis(200));
    let folder = desk.folder.clone();
    desk.close();
    assert!(!everything_in(&folder).contains("Marker draft"));
}
