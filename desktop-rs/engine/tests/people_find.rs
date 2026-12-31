//! Words in one chat with a teammate, and the way back to what was found.

mod common;
#[path = "common/people.rs"]
mod desk;

use clarp_engine::people::Link;
use desk::{Desk, org, rows, say, words};
use serde_json::json;

const HISTORY: &str = "/v1/rooms/room_alice_bob/history";

#[test]
fn words_are_found_in_one_chat_and_in_what_is_here_when_the_organization_is_away() {
    let org = org("people-find", &[]);
    for (from, body) in [("bob", "The marigold plan"), ("bob", "Something else"), ("carol", "Marigold again"), ("bob", "Is MARIGOLD done?")] {
        say(&org, from, body);
    }
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("the chat", |people| words(people, &bob).len() == 3);
    desk.people.find_in(&bob, " marigold ");
    assert!(desk.people.found_in(&bob, "marigold").pending);
    desk.until("an answer", |people| people.found_in(&bob, "marigold").answered);
    let found = desk.people.found_in(&bob, "marigold");
    let all: Vec<String> = rows(&desk.people, &bob).iter().map(|row| row.id.clone()).collect();
    assert_eq!(found.ids, [all[0].clone(), all[2].clone()], "the oldest first, and nothing carol said");
    assert_eq!((found.total, found.local, found.truncated), (2, false, false));
    assert!(!desk.people.found_in(&bob, "plan").answered, "nobody was asked for that");
    assert!(!desk.people.found_in(&desk.chat("carol"), "marigold").answered);
    desk.people.find_in(&bob, "");
    assert!(desk.people.found_in(&bob, "").answered && desk.people.found_in(&bob, "").ids.is_empty());

    org.control("/__control/offline", json!({}));
    desk.until("away", |people| people.organizations()[0].link == Link::Offline);
    desk.people.find_in(&bob, "marigold");
    let found = desk.people.found_in(&bob, "marigold");
    assert_eq!((found.answered, found.local, found.ids.len()), (true, true, 2));
}

#[test]
fn a_chat_is_read_back_to_what_was_found_in_it() {
    let org = org("people-reach", &[]);
    say(&org, "bob", "The needle");
    for line in 0..620 {
        say(&org, "bob", &format!("Line {line}"));
    }
    let mut desk = Desk::at(&org);
    desk.until("the list", |people| people.chats().len() == 1);
    desk.people.search("needle");
    desk.until("it is found", |people| people.hits().messages.len() == 1);
    let id = desk.people.hits().messages[0].message.id.clone();

    // The way back begins once the chat is there.
    let bob = desk.open("bob");
    desk.until("the newest", |people| !words(people, &bob).is_empty());
    assert!(desk.people.reach(&bob, &id));
    assert!(desk.people.reaching(&bob));
    desk.until("it is reached", |people| !people.reaching(&bob));
    assert_eq!(words(&desk.people, &bob)[0], "The needle");
    let row = desk.people.row_of(&bob, &id);
    assert!(rows(&desk.people, &bob).iter().any(|other| other.id == row));
    let pages = org.requests("GET", HISTORY).len();
    assert!(pages <= 3, "{pages} pages");

    assert!(desk.people.reach(&bob, &id) && !desk.people.reaching(&bob), "it is here already");
    assert!(!desk.people.reach(&bob, "msg_unknown"), "nobody knows how far back that is");
}

/// What one wrote has the row it had before it was sent.
#[test]
fn ones_own_message_is_found_by_the_row_it_has() {
    let org = org("people-own-row", &[]);
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.people.send(&bob, "My marigold", Vec::new());
    desk.until("it is there", |people| rows(people, &bob).first().is_some_and(|row| !row.pending));
    desk.people.find_in(&bob, "marigold");
    desk.until("an answer", |people| people.found_in(&bob, "marigold").answered);
    let found = desk.people.found_in(&bob, "marigold").ids;
    assert_eq!(desk.people.row_of(&bob, &found[0]), rows(&desk.people, &bob)[0].id);
}
