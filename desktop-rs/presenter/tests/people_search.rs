//! What the search page says of a message that a teammate or an agent wrote.

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{DirectMessage, OrgKey, RoomId};
use clarp_engine::people::Hit;
use clarp_presenter::people::{hit_line, hit_snippet};

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn hit(from: &str, agent: Option<&str>, body: &str) -> Hit {
    Hit {
        chat: ChatKey::Teammate { org: OrgKey::new("org-alpha", "http://127.0.0.1:0"), user: user("bob") },
        name: "bob".into(),
        organization: "org-alpha".into(),
        message: DirectMessage {
            id: "msg_1".into(),
            seq: 7,
            from: user(from),
            from_name: from.into(),
            agent: agent.map(str::to_owned),
            written_by: None,
            body: body.into(),
            reply_to: None,
            artifacts: Vec::new(),
            ts_ms: 1_000,
            room: RoomId::new("room_alice_bob").unwrap(),
        },
    }
}

#[test]
fn a_found_message_says_whose_chat_it_is_in_and_who_wrote_it() {
    let me = user("alice");
    let said = |hit: &Hit, several| hit_line(hit, Some(&me), "14:03", several);
    assert_eq!(said(&hit("bob", None, "x"), false), "bob, 14:03", "whose chat it is says who wrote it");
    assert_eq!(said(&hit("alice", None, "x"), false), "bob, you, 14:03");
    assert_eq!(said(&hit("bob", None, "x"), true), "bob, 14:03, org-alpha");
    let agent = said(&hit("alice", Some("agent-alice"), "x"), false);
    assert!(agent.contains("agent-alice") && agent.contains("alice") && !agent.contains("you"), "{agent}");
}

/// Before the organization has said who is signed in, nobody is "you".
#[test]
fn nobody_is_taken_for_the_person_who_searches() {
    assert_eq!(hit_line(&hit("alice", None, "x"), None, "14:03", false), "bob, 14:03");
}

#[test]
fn the_words_that_were_searched_for_are_marked() {
    let found = hit_snippet(&hit("bob", None, "The Release\nis on friday"), "release FRI");
    let marked: Vec<_> = found.iter().filter(|part| part.mark).map(|part| part.text.as_str()).collect();
    assert_eq!(marked, ["Release", "fri"]);
    assert_eq!(found.iter().map(|part| part.text.as_str()).collect::<String>(), "The Release is on friday");
}

#[test]
fn a_long_message_is_cut_around_what_was_found() {
    let body = format!("{} needle {}", "before ".repeat(80), "after ".repeat(80));
    let found = hit_snippet(&hit("bob", None, &body), "needle");
    let text: String = found.iter().map(|part| part.text.as_str()).collect();
    assert!(text.contains("needle") && text.starts_with('…') && text.chars().count() < 200, "{text}");
}
