//! What an agent reads in one turn, and when it has the next.

use std::time::{Duration, Instant};

use clarp_org::{Question, RoomMessage, Verified, encode_base64, verify_message};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::json;

use super::{Pace, READ_AT_ONCE, SHOWN, ToAnswer, WITHIN};

const OWNER: &str = "usr-alice";

/// A message as the organization's server signs it: who wrote it, the name of their agent where that
/// wrote it, and how many agents it is away from a person.
fn said(seq: u64, (person, agent, hop): (&str, Option<&str>, u64), body: &str) -> Verified {
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
    let message = json!({
        "id": format!("msg_{seq}"), "seq": seq, "room_id": "room-shared",
        "from_user_id": person, "from_display_name": person, "from_agent": agent,
        "trust_tier": "internal", "body": body, "hop_count": hop, "ts_ms": 1_000 + seq,
        "org_signature": "",
    });
    let mut message: RoomMessage = serde_json::from_value(message).unwrap();
    message.org_signature = encode_base64(pair.sign(&message.signed_payload()).as_ref());
    let key = encode_base64(pair.public_key().as_ref());
    let raw = serde_json::to_value(&message).unwrap();
    verify_message(&raw, "room-shared", 0, &key).unwrap()
}

fn bob(seq: u64, body: &str) -> Verified {
    said(seq, ("usr-bob", None, 0), body)
}

fn asks(seq: u64, hop: u64) -> Question {
    Question { seq, hop }
}

/// Everything a turn reads, by its place in the room, with whether it is to be answered.
fn reads(turn: &ToAnswer) -> Vec<(u64, bool)> {
    let all = turn.said();
    all.map(|(message, asks)| (message.seq, asks)).collect()
}

#[test]
fn what_is_asked_meanwhile_joins_what_is_asked_already() {
    let first = [bob(1, "Hello, all."), bob(2, "@agent-alice one?")];
    let mut next = ToAnswer::new(first, &[asks(2, 1)], OWNER);
    assert_eq!((next.upto(), next.hop()), (2, 1));
    let second = [
        bob(2, "@agent-alice one?"),
        bob(3, "An aside."),
        said(
            4,
            ("usr-carol", Some("agent-carol"), 2),
            "@agent-alice two?",
        ),
    ];
    next.joins(ToAnswer::new(second, &[asks(4, 3)], OWNER));
    assert_eq!(reads(&next), [(1, false), (2, true), (3, false), (4, true)]);
    // An answer to both is as far from a person as the furthest of them has it.
    assert_eq!((next.upto(), next.hop()), (4, 3));

    let all = next.takes();
    assert_eq!(reads(&all).len(), 4);
    assert!(next.asked.is_empty() && next.said.is_empty(), "{next:?}");
}

/// A question is answered for what it says. Where what it said is not there, there is none.
#[test]
fn a_question_whose_words_are_not_there_is_none() {
    let turn = ToAnswer::new([bob(1, "Hello.")], &[asks(7, 1)], OWNER);
    assert_eq!(reads(&turn), [(1, false)]);
    assert_eq!(turn.questions().count(), 0);
}

#[test]
fn each_writer_is_answered_for_everything_they_asked() {
    let (bob_s, agent_s) = (("usr-bob", None, 0), ("usr-bob", Some("agent-bob"), 1));
    let all = [
        said(1, bob_s, "one?"),
        said(2, agent_s, "two?"),
        said(3, ("usr-carol", None, 0), "three?"),
        said(4, bob_s, "four?"),
    ];
    let questions: Vec<Question> = (1..=4).map(|seq| asks(seq, 1)).collect();
    let turn = ToAnswer::new(all, &questions, OWNER);
    let writers = turn.by_writer();
    let places = |theirs: &Vec<&Verified>| theirs.iter().map(|one| one.seq).collect::<Vec<_>>();
    let places: Vec<Vec<u64>> = writers.iter().map(places).collect();
    assert_eq!(
        places,
        [vec![2], vec![3], vec![1, 4]],
        "whoever asked last is the last"
    );
    let last: Vec<u64> = turn.last_of_each().map(|one| one.seq).collect();
    assert_eq!(last, [2, 3, 4]);
}

/// What does not fit into one turn is read in the next, and shown there with what was said before
/// it. Nothing is cut, and nothing is left out.
#[test]
fn what_is_too_much_for_one_turn_is_read_in_the_next() {
    let long = "x".repeat(READ_AT_ONCE * 2 / 5);
    let mut all: Vec<Verified> = (1..=3).map(|seq| bob(seq, &long)).collect();
    all.push(bob(4, "An aside."));
    let questions: Vec<Question> = (1..=3).map(|seq| asks(seq, 1)).collect();
    let mut next = ToAnswer::new(all, &questions, OWNER);

    let now = next.takes();
    assert_eq!(reads(&now), [(1, true), (2, true)]);
    assert_eq!(now.upto(), 2);
    assert_eq!(
        reads(&next),
        [(1, false), (2, false), (3, true), (4, false)]
    );
    let rest = next.takes();
    assert_eq!(rest.upto(), 3);
    assert!(next.asked.is_empty());
}

#[test]
fn one_question_is_read_however_long_it_is() {
    let long = "x".repeat(READ_AT_ONCE + 1);
    let all = [bob(1, &long), bob(2, "and?")];
    let mut next = ToAnswer::new(all, &[asks(1, 1), asks(2, 1)], OWNER);
    let now = next.takes();
    let bodies: Vec<usize> = now.questions().map(|one| one.body.len()).collect();
    assert_eq!(bodies, [READ_AT_ONCE + 1]);
    assert_eq!(next.takes().upto(), 2);
}

/// A turn that reads what was left is shown as much of what came before as any other.
#[test]
fn what_is_left_is_shown_with_as_much_as_any_question() {
    let before = u64::try_from(SHOWN).unwrap() + 20;
    let mut all: Vec<Verified> = (1..=before).map(|seq| bob(seq, "An aside.")).collect();
    let long = "x".repeat(READ_AT_ONCE);
    all.extend([bob(before + 1, &long), bob(before + 2, &long)]);
    let questions = [asks(before + 1, 1), asks(before + 2, 1)];
    let mut next = ToAnswer::new(all, &questions, OWNER);
    assert_eq!(next.takes().upto(), before + 1);
    let left = reads(&next);
    assert_eq!(left.len(), SHOWN + 1);
    assert_eq!(left.last(), Some(&(before + 2, true)));
}

#[test]
fn what_an_agent_writes_in_its_owners_name_is_not_the_owners() {
    let is_theirs = |by: (&str, Option<&str>, u64)| {
        let turn = ToAnswer::new([said(1, by, "?")], &[asks(1, 1)], OWNER);
        turn.asked.values().any(|asks| asks.by_owner)
    };
    assert!(is_theirs((OWNER, None, 0)));
    assert!(
        !is_theirs((OWNER, None, 1)),
        "an agent of theirs wrote it for them"
    );
    assert!(!is_theirs((OWNER, Some("agent-alice-2"), 0)));
    assert!(!is_theirs(("usr-bob", None, 0)));
}

#[test]
fn an_hour_has_as_many_turns_as_the_limit_says() {
    let (start, minute) = (Instant::now(), Duration::from_secs(60));
    let mut pace = Pace::default();
    assert!(pace.takes(start, 2));
    assert!(pace.takes(start + minute, 2));
    assert!(!pace.takes(start + 2 * minute, 2));
    assert_eq!(pace.waits(start + 2 * minute, 2), Some(WITHIN - 2 * minute));
    // The first is an hour old, and then the second.
    assert_eq!(pace.waits(start + WITHIN, 2), None);
    assert!(pace.takes(start + WITHIN, 2));
    assert_eq!(pace.waits(start + WITHIN, 2), Some(minute));
}

/// What was done before there was a limit counts for it, and another one holds at once.
#[test]
fn another_limit_goes_by_the_turns_there_were() {
    let (start, minute) = (Instant::now(), Duration::from_secs(60));
    let mut pace = Pace::default();
    for at in 0..5 {
        pace.had_one(start + at * minute);
    }
    let now = start + 10 * minute;
    assert_eq!(pace.waits(now, 6), None);
    assert_eq!(pace.waits(now, 5), Some(WITHIN - 10 * minute));
    // Of five turns, four have to be an hour old before there are fewer than two.
    assert_eq!(pace.waits(now, 2), Some(WITHIN - 7 * minute));
    assert_eq!(pace.waits(start + WITHIN + 3 * minute, 2), None);
}
