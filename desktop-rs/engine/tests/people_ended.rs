//! What is left of an organization on this computer once the person's right to
//! it is gone: nothing.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::path::Path;
use std::time::{Duration, Instant};

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{OrgConnection, OrgKey};
use clarp_engine::people::{Link, NewFile, People, PeopleChange};
use common::Host;
use desk::{Desk, connection, everything_in, on_server, org, rows, say, words};
use serde_json::json;

const HISTORY: &str = "/v1/rooms/room_alice_bob/history";

fn file(folder: &Path, name: &str, content: &str) -> NewFile {
    let path = folder.join(name);
    std::fs::write(&path, content).unwrap();
    NewFile { path, name: name.into(), content_type: "text/plain".into() }
}

fn ready(people: &People, chat: &ChatKey) -> bool {
    people.attached(chat).next().is_some() && people.attached(chat).all(|file| !file.copying)
}

/// What bob made, and alice may read.
fn theirs(org: &Host, content: &str) -> String {
    let made = org.control_json("/__control/artifact", json!({
        "by": "bob", "title": "Plan", "content": content, "content_type": "text/markdown", "scope": "private",
        "members": [{"user_id": "usr_alice", "role": "view"}],
    }));
    made["artifact_id"].as_str().unwrap().to_owned()
}

fn why(desk: &Desk) -> Vec<String> {
    let whys = desk.changes.iter().filter_map(|change| match change {
        PeopleChange::NotDone(why) => Some(why.clone()),
        _ => None,
    });
    whys.collect()
}

fn names(people: &People) -> Vec<ChatKey> {
    people.chats().iter().map(|row| row.chat.clone()).collect()
}

fn open_both(alpha: &Host, beta: &Host) -> (Desk, OrgKey, ChatKey, ChatKey) {
    say(alpha, "bob", "The plan for Friday");
    say(beta, "bob", "Lunch on Friday");
    let mut desk = Desk::new(&alpha.dir.join("people"));
    let key = desk.join(connection(alpha, "org-alpha"));
    desk.join(connection(beta, "org-beta"));
    let (bob, other) = (desk.chat("bob"), desk.chat_in("org-beta", "bob"));
    desk.people.open(&bob);
    desk.people.open(&other);
    desk.until("what was said in both", |people| words(people, &bob).len() == 1 && words(people, &other).len() == 1 && people.chats().len() == 2);
    (desk, key, bob, other)
}

/// Another device of theirs has signed this computer out, or its sign-in has
/// run out.
#[test]
fn a_sign_in_that_is_over_leaves_nothing_here() {
    let (alpha, beta) = (org("ended-alpha", &[]), org("ended-beta", &["--org", "org-beta"]));
    let id = theirs(&alpha, "marigold");
    let (mut desk, key, bob, other) = open_both(&alpha, &beta);
    desk.people.attach(&bob, file(&alpha.dir, "notes.txt", "as they were"));
    desk.until("it is kept", |people| ready(people, &bob));
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.detail.is_some()));
    let folder = desk.folder.clone();
    desk.people.flush();
    assert!(everything_in(&folder).contains("The plan for Friday") && everything_in(&folder).contains("as they were"));
    desk.pump();
    desk.changes.clear();

    desk.ended.push(key.clone());
    desk.tell();
    assert!(rows(&desk.people, &bob).is_empty() && !desk.people.conversation(&bob).unwrap().loading(), "at once");
    assert!(desk.people.attached(&bob).next().is_none());
    assert_eq!(names(&desk.people), std::slice::from_ref(&other));
    assert!(desk.people.artifact_closed(&key, &id) && desk.people.known_artifact(&key, &id).is_none());
    assert_eq!(desk.people.organization(&key).unwrap().link, Link::SignedOut);
    let person = desk.people.person(&bob).unwrap();
    assert_eq!((person.name, person.writable), ("bob", false), "whose chat it was stands over it");
    assert!(!desk.people.send(&bob, "Hello?", Vec::new()));
    assert!(desk.people.attach(&bob, file(&alpha.dir, "more.txt", "too late")).is_none());

    desk.pump();
    for told in [PeopleChange::Closed(key.clone(), None), PeopleChange::Conversation(bob.clone()), PeopleChange::Artifact(key.clone(), id.clone())] {
        assert!(desk.changes.contains(&told), "{told:?}");
    }
    assert_eq!(why(&desk).len(), 1);
    assert!(why(&desk)[0].contains("org-alpha"), "{:?}", why(&desk));
    desk.changes.clear();
    desk.tell();
    desk.settle(Duration::from_millis(200));
    assert!(why(&desk).is_empty(), "once");
    assert_eq!(words(&desk.people, &other), ["Lunch on Friday"]);
    desk.close();
    let kept = everything_in(&folder);
    assert!(!kept.contains("The plan") && !kept.contains("as they were") && !kept.contains("too late") && kept.contains("Lunch on Friday"), "{kept}");
}

/// What keeps the sign-in may be locked. That says nothing about it.
#[test]
fn a_sign_in_that_is_not_found_takes_nothing_away() {
    let org = org("ended-missing", &[]);
    say(&org, "bob", "The plan for Friday");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("the list", |people| people.chats().len() == 1);
    desk.join(OrgConnection { access_token: String::new(), ..connection(&org, "org-alpha") });
    desk.settle(Duration::from_millis(200));
    assert_eq!(words(&desk.people, &bob), ["The plan for Friday"]);
    assert!(desk.people.send(&bob, "I will be there", Vec::new()), "it waits");
    assert!(why(&desk).is_empty());
    desk.join(connection(&org, "org-alpha"));
    desk.until("it is there", |people| rows(people, &bob).len() == 2 && !rows(people, &bob)[1].pending);
    assert_eq!(on_server(&org, "bob"), ["The plan for Friday", "I will be there"]);
}

/// It was asked for while it could be read.
#[test]
fn what_was_under_way_brings_nothing_back() {
    let org = org("ended-late", &[]);
    say(&org, "bob", "The plan for Friday");
    let mut desk = Desk::at(&org);
    let (key, bob) = (connection(&org, "org-alpha").key(), desk.chat("bob"));
    desk.until("the list", |people| people.chats().len() == 1);
    let lists = org.requests("GET", "/v1/dms").len();
    for path in ["/history", "/v1/dms"] {
        org.control("/__control/hold", json!({"path": path}));
    }
    desk.people.open(&bob);
    say(&org, "bob", "And for Monday");
    desk.until("both are asked for", |_| !org.requests("GET", HISTORY).is_empty() && org.requests("GET", "/v1/dms").len() > lists);
    desk.ended.push(key);
    desk.tell();
    org.control("/__control/release", json!({}));
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        desk.pump();
        assert!(rows(&desk.people, &bob).is_empty() && desk.people.chats().is_empty(), "not for a moment");
        std::thread::sleep(Duration::from_millis(1));
    }
    let folder = desk.folder.clone();
    desk.close();
    assert!(!everything_in(&folder).contains("Friday"));
}

/// The list has nobody to whom nothing has arrived yet.
#[test]
fn what_was_written_to_somebody_new_goes_too() {
    for (name, removed) in [("ended-new", false), ("ended-new-removed", true)] {
        let org = org(name, &[]);
        let mut desk = Desk::at(&org);
        let (key, carol) = (connection(&org, "org-alpha").key(), desk.open("carol"));
        desk.until("who it is", |people| people.person(&carol).is_some_and(|person| person.name == "carol"));
        org.control("/__control/offline", json!({}));
        desk.until("away", |people| people.organizations()[0].link == Link::Offline);
        desk.people.attach(&carol, file(&org.dir, "one.txt", "goes with it"));
        desk.until("it is kept", |people| ready(people, &carol));
        assert!(desk.people.send_draft(&carol, "The plan for Friday"));
        desk.people.attach(&carol, file(&org.dir, "two.txt", "still a draft"));
        desk.until("that one too", |people| ready(people, &carol));
        let folder = desk.folder.clone();
        desk.people.flush();
        assert!(["The plan for Friday", "goes with it", "still a draft"].iter().all(|held| everything_in(&folder).contains(held)));

        if removed { desk.removed.push(key) } else { desk.ended.push(key) }
        desk.tell();
        assert!(desk.people.chats().is_empty() && rows(&desk.people, &carol).is_empty() && desk.people.attached(&carol).next().is_none());
        desk.close();
        let kept = everything_in(&folder);
        assert!(!["The plan", "goes with it", "still a draft"].iter().any(|held| kept.contains(held)), "{kept}");
    }
}

/// They signed in again on this computer, which makes it a new one there.
/// What it kept is from before.
#[test]
fn a_computer_that_is_not_let_in_keeps_nothing_and_sends_nothing_later() {
    let org = org("ended-not-allowed", &[]);
    say(&org, "bob", "The plan for Friday");
    let mut desk = Desk::at(&org);
    let (bob, carol) = (desk.open("bob"), desk.open("carol"));
    org.control("/__control/offline", json!({}));
    desk.until("away", |people| people.organizations()[0].link == Link::Offline);
    assert!(desk.people.send(&carol, "For carol alone", Vec::new()));
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("For carol alone") && everything_in(&folder).contains("Friday"));

    let set = |private_from: serde_json::Value| org.control("/__control/device", json!({"id": "dev_desktop", "set": {"private_from_ms": private_from}}));
    set(json!(null));
    org.control("/__control/online", json!({}));
    let mut desk = Desk::new(&folder);
    let key = desk.join(connection(&org, "org-alpha"));
    desk.people.open(&bob);
    desk.until("it waits to be let in", |people| people.organization(&key).unwrap().waits);
    desk.until("what was kept is gone", |people| people.chats().is_empty() && rows(people, &bob).is_empty());
    desk.pump();
    assert!(desk.changes.contains(&PeopleChange::Closed(key.clone(), None)));
    assert_eq!(why(&desk).len(), 1, "{:?}", why(&desk));
    desk.people.flush();
    assert!(!everything_in(&folder).contains("For carol alone") && !everything_in(&folder).contains("Friday"));

    // It asked for carol's chat once, before it heard that it may not.
    let asked = org.requests("POST", "/v1/dms").len();
    set(json!(0));
    desk.until("it is let in", |people| !people.organization(&key).unwrap().waits && people.chats().len() == 1);
    desk.settle(Duration::from_millis(300));
    assert!(org.requests("POST", "/v1/dms").len() == asked && on_server(&org, "carol").is_empty(), "nobody gets it later");
}

#[test]
fn signing_in_again_brings_the_chats_back() {
    let org = org("ended-again", &[]);
    say(&org, "bob", "The plan for Friday");
    let mut desk = Desk::at(&org);
    let (key, bob) = (connection(&org, "org-alpha").key(), desk.open("bob"));
    desk.ended.push(key.clone());
    desk.tell();
    desk.settle(Duration::from_millis(100));
    assert!(desk.people.organization(&key).unwrap().is_over());
    say(&org, "bob", "Or Monday?");
    desk.ended.clear();
    desk.tell();
    desk.until("all of it", |people| words(people, &bob) == ["The plan for Friday", "Or Monday?"] && people.chats().len() == 1);
    assert!(desk.people.send(&bob, "Monday", Vec::new()));
    desk.until("it is there", |people| !rows(people, &bob)[2].pending);
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("Or Monday?"));
}

/// The palette and the find bar show what was there.
#[test]
fn what_was_found_goes_with_the_organization() {
    let (alpha, beta) = (org("ended-found", &[]), org("ended-found-beta", &["--org", "org-beta"]));
    let (mut desk, key, bob, other) = open_both(&alpha, &beta);
    desk.people.look_up("");
    desk.people.search("friday");
    desk.people.find_in(&bob, "friday");
    desk.until("all answers", |people| {
        !people.found().loading && !people.hits().loading && people.hits().messages.len() == 2 && people.found_in(&bob, "friday").answered
    });
    assert_eq!(desk.people.found_in(&bob, "friday").ids.len(), 1);
    desk.ended.push(key);
    desk.tell();
    let organizations = desk.people.found().people.iter().map(|found| found.organization.clone()).collect::<Vec<_>>();
    assert!(!organizations.is_empty() && organizations.iter().all(|name| name == "org-beta"), "{organizations:?}");
    assert_eq!(desk.people.hits().messages.iter().map(|hit| hit.chat.clone()).collect::<Vec<_>>(), [other]);
    let found = desk.people.found_in(&bob, "friday");
    assert!(found.answered && found.ids.is_empty(), "nobody waits for an answer");
}
