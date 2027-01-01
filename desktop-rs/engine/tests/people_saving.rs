//! What stands in a chat with a teammate is kept as an artifact of one's
//! own, against the fake organization.

mod common;
#[path = "common/people.rs"]
mod desk;

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::{PeopleChange, SavedWords};
use common::Host;
use desk::{Desk, answered, org, rows, say};
use serde_json::{Value, json};

const WORDS: &str = "# Where to count\n\nAt the **north** shore.\n";

/// What became of the words in `row`, once it is known.
fn outcome(desk: &mut Desk, chat: &ChatKey, row: &str) -> Result<String, String> {
    for _ in 0..200 {
        let found = desk.changes.iter().find_map(|change| match change {
            PeopleChange::Saved(SavedWords { chat: of, row: which, artifact }) if of == chat && which == row => Some(artifact.clone()),
            _ => None,
        });
        if let Some(found) = found {
            desk.changes.clear();
            return found;
        }
        desk.settle(std::time::Duration::from_millis(50));
    }
    panic!("nobody heard what became of it");
}

fn kept(org: &Host) -> Vec<Value> {
    org.control_json("/__control/state", json!({}))["artifacts"].as_array().unwrap().clone()
}

#[test]
fn words_become_an_artifact_that_nobody_else_can_read() {
    let org = org("words-kept", &[]);
    say(&org, "bob", WORDS);
    let mut desk = Desk::at(&org);
    let chat = desk.open("bob");
    desk.until("bob’s words", |people| rows(people, &chat).len() == 1);
    let row = rows(&desk.people, &chat)[0].id.clone();
    assert!(desk.people.keeps_copies(&chat));

    desk.people.save_words(&chat, &row, WORDS);
    let id = outcome(&mut desk, &chat, &row).expect("they are kept");
    let kept = kept(&org);
    let [made] = &kept[..] else { panic!("one artifact: {kept:?}") };
    assert_eq!(made["artifact_id"], id);
    assert_eq!((&made["scope"], &made["members"]), (&json!("private"), &json!([])), "nobody else was let in");
    let asked = &answered(&org, "POST", "/v1/artifacts")[0]["body"];
    let as_sent = ["title", "summary", "content", "content_type", "artifact_kind"].map(|field| asked[field].as_str().unwrap());
    assert_eq!(as_sent, ["Where to count", "Where to count At the north shore.", WORDS, "text/markdown", "document"]);
    assert!(asked.get("source_room_id").is_none() && !asked.to_string().contains("bob"), "the copy names neither the chat nor who wrote it: {asked}");
}

#[test]
fn what_is_not_kept_says_why() {
    let org = org("words-not-kept", &[]);
    say(&org, "bob", WORDS);
    let mut desk = Desk::at(&org);
    let chat = desk.open("bob");
    desk.until("bob’s words", |people| rows(people, &chat).len() == 1);
    let row = rows(&desk.people, &chat)[0].id.clone();

    org.control("/__control/fail", json!({"method": "POST", "path": "/v1/artifacts", "status": 413, "error": "payload_too_large", "message": "no"}));
    desk.people.save_words(&chat, &row, WORDS);
    assert_eq!(outcome(&mut desk, &chat, &row).unwrap_err(), "This is too large for your organization.");

    org.control("/__control/offline", json!({}));
    desk.people.save_words(&chat, &row, WORDS);
    assert_eq!(outcome(&mut desk, &chat, &row).unwrap_err(), "Your organization couldn’t be reached. Check your connection and try again.");
    assert!(desk.people.keeps_copies(&chat), "it can still be tried");
    org.control("/__control/online", json!({}));
    assert!(kept(&org).is_empty(), "nothing was kept");

    // There is nothing in it to keep.
    desk.changes.clear();
    desk.people.save_words(&chat, &row, " \n");
    desk.settle(std::time::Duration::from_millis(100));
    assert!(!desk.changes.iter().any(|change| matches!(change, PeopleChange::Saved(_))));
}

#[test]
fn words_whose_answer_got_lost_are_kept_once() {
    let org = org("words-lost", &[]);
    say(&org, "bob", WORDS);
    let mut desk = Desk::at(&org);
    let chat = desk.open("bob");
    desk.until("bob’s words", |people| rows(people, &chat).len() == 1);
    let row = rows(&desk.people, &chat)[0].id.clone();
    org.control("/__control/fail", json!({"method": "POST", "path": "/v1/artifacts", "after": true}));
    desk.people.save_words(&chat, &row, WORDS);
    assert!(outcome(&mut desk, &chat, &row).is_err());
    desk.people.save_words(&chat, &row, WORDS);
    let first = outcome(&mut desk, &chat, &row).expect("they are kept");
    assert_eq!(kept(&org).len(), 1);
    // Whoever keeps them once more wants that.
    desk.people.save_words(&chat, &row, WORDS);
    assert_ne!(outcome(&mut desk, &chat, &row).expect("they are kept again"), first);
    assert_eq!(kept(&org).len(), 2);
}

#[test]
fn an_older_organization_keeps_no_copies() {
    let org = org("words-older", &[]);
    org.control("/__control/capabilities", json!({"without": ["artifact_refs"]}));
    say(&org, "bob", WORDS);
    let mut desk = Desk::at(&org);
    let chat = desk.open("bob");
    desk.until("what it can do is known", |people| !people.keeps_copies(&chat));
}
