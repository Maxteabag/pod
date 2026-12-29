use super::brief::{Brief, Checked, Reading};
use super::inspector::{Check, Outcome, Stage};
use super::*;
use std::time::Instant;

fn segment(seq: u32, text: &str) -> Segment {
    Segment {
        seq,
        text: text.into(),
        start_ms: Some(61_200),
        end_ms: None,
        speaker: None,
    }
}

#[test]
fn only_the_newest_words_are_taken_and_only_once() {
    let mut stream = Stream::default();
    assert_eq!(stream.take(), None);
    assert!(stream.offer(1, "the pier", 'a'));
    assert_eq!(stream.take(), Some((1, 'a')));
    assert_eq!(stream.take(), None);
    assert_eq!(stream.unsettled, "the pier", "they stay to be seen");

    assert!(stream.offer(2, "the peer", 'b'));
    assert!(stream.offer(4, "the pier is", 'd'));
    assert!(!stream.offer(3, "the pier i", 'c'), "came too late");
    assert!(!stream.offer(4, "again", 'e'), "came twice");
    assert_eq!(stream.unsettled, "the pier is");
    assert_eq!(stream.take(), Some((4, 'd')));

    assert!(stream.offer(5, "", 'f'));
    assert_eq!(stream.unsettled, "");
}

#[test]
fn settled_words_are_told_with_their_place_and_speaker() {
    let mut second = segment(1, "Two.");
    (second.start_ms, second.speaker) = (None, Some("B".into()));
    assert_eq!(
        json!(told(&[segment(0, "One."), second])),
        json!([
            {"segment": 0, "at": "1:01", "speaker": null, "text": "One."},
            {"segment": 1, "at": null, "speaker": "B", "text": "Two."},
        ])
    );
}

#[test]
fn a_check_says_which_words_it_was_about_in_one_line() {
    let shown = [segment(0, "One."), segment(3, "The fog\nis in.")];
    let check = Check::new(
        7,
        Stage::Handler,
        Instant::now(),
        (&shown, "and the"),
        Outcome::Waited,
        "Only\n thinking  aloud.",
    );
    assert!(check.id.starts_with("chk_"));
    let mut row = json!(check);
    (row["id"], row["latency_ms"]) = (Value::Null, Value::Null);
    assert_eq!(
        row,
        json!({
            "id": null, "at_ms": 7, "latency_ms": null, "stage": "handler", "outcome": "waited",
            "reason": "Only thinking aloud.", "segment": 3, "excerpt": "The fog is in. and the",
            "action_ids": [],
        })
    );
}

#[test]
fn a_snapshot_holds_every_finding_with_its_words_and_does_not_change_afterwards() {
    let mut brief = Brief::default();
    let old = brief.start(1, 1, ("read", "old"), None);
    let whole = brief.start(2, 2, ("delegate", "verify"), None);
    let part = brief.start(3, 2, ("read", "fact"), Some(&whole));
    brief.finish(4, &old, Ok("found".into()));
    brief.finish(5, &part, Err("no such file".into()));
    brief.reading = Some(Reading {
        revision: 1,
        notes: "It is old.".into(),
        draft: String::new(),
        cite: vec![old.clone()],
    });
    let frozen = brief.snapshot(2);
    assert_eq!(
        frozen,
        json!({
            "revision": 2,
            // Made for earlier words, and says so.
            "reading": {"revision": 1, "notes": "It is old.", "draft": "", "cite": [&old]},
            "receipts": [
                {"id": &old, "revision": 1, "kind": "read", "argument": "old", "parent": null,
                 "started_ms": 1, "finished_ms": 4, "status": "completed", "result": "found"},
                {"id": &whole, "revision": 2, "kind": "delegate", "argument": "verify", "parent": null,
                 "started_ms": 2, "finished_ms": null, "status": "running", "result": ""},
                {"id": &part, "revision": 2, "kind": "read", "argument": "fact", "parent": &whole,
                 "started_ms": 3, "finished_ms": 5, "status": "failed", "result": "no such file"},
            ],
        })
    );

    brief.finish(6, &whole, Ok("done".into()));
    brief.finish(7, &whole, Err("came twice".into()));
    let later = brief.snapshot(2);
    assert_eq!(later["receipts"][1]["result"], "done");
    assert_eq!(later["receipts"][1]["finished_ms"], 6);
    assert_eq!(frozen["receipts"][1]["status"], "running");
}

#[test]
fn a_check_of_a_brief_stands_with_the_number_of_its_words() {
    let shown = [segment(0, "One.")];
    let check = Check::new(
        7,
        Stage::Handler,
        Instant::now(),
        (&shown, ""),
        Outcome::Acted,
        "",
    );
    let mut brief = Brief::default();
    brief.checks.push(Checked { revision: 4, check });
    let rows = json!(brief.checks);
    assert_eq!(rows[0]["revision"], 4);
    assert_eq!(rows[0]["outcome"], "acted");
}
