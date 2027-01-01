//! What the person does with the versions of what they read, as the side panel
//! asks it: which line stands over it, where the keys are, and what they mean.

use chrono::{DateTime, TimeZone, Utc};
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_presenter::history::reading::{Coming, Leave, Move, Reading, around};
use clarp_presenter::history::{Choice, Notice};

fn now() -> DateTime<Utc> {
    clarp_core::i18n::set_current("en");
    Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap()
}

fn version(number: u64) -> Version {
    let at_ms = now().timestamp_millis() - 86_400_000;
    Version { number, at_ms, author: Author::Member("bob".into()), ..Version::default() }
}

/// Versions 5 to 2 are known, and 1 is not.
fn page() -> VersionPage {
    VersionPage { versions: [5, 4, 3, 2].map(version).into(), current: 5, more: true }
}

fn told(text: &str, choices: &[Choice]) -> Notice {
    Notice { text: text.into(), choices: choices.to_vec(), ..Notice::default() }
}

#[test]
fn escape_leaves_one_thing_at_a_time() {
    let mut reading = Reading { open: true, looking: Some(version(3)), notice: Some(told("bob saved version 6 just now.", &[Choice::Look])), ..Reading::default() };
    assert_eq!(reading.leaves(), Leave::Notice);
    // What waits for an answer is not put away. It has to be decided.
    reading.notice = Some(Notice { stays: true, ..told("bob saved version 6 just now.", &[Choice::Mine, Choice::Theirs]) });
    assert_eq!(reading.leaves(), Leave::Earlier);
    reading.notice = None;
    assert_eq!(reading.leaves(), Leave::Earlier);
    reading.looking = None;
    // One that is still on its way was asked for too.
    reading.coming = Some(Coming::Earlier(2));
    assert_eq!(reading.leaves(), Leave::Earlier);
    reading.coming = Some(Coming::Newest(5));
    assert_eq!(reading.leaves(), Leave::List);
    reading.open = false;
    assert_eq!(reading.leaves(), Leave::Nothing, "the panel itself");
}

#[test]
fn the_line_says_what_was_done_and_then_which_version_is_read() {
    let mut reading = Reading { looking: Some(version(3)), ..Reading::default() };
    let line = reading.line(&page(), true, &now()).unwrap();
    assert_eq!((line.text.as_str(), line.choices.as_slice()), ("Version 3, bob, Dec 23", [Choice::Restore(3), Choice::Current].as_slice()));
    assert!(line.stays, "it says what is on screen");
    assert_eq!(reading.line(&page(), false, &now()).unwrap().choices, [Choice::Current], "whoever may not change it is offered no way to");
    let first = told("bob saved version 6 just now.", &[Choice::Look, Choice::Anyway(3)]);
    reading.notice = Some(first.clone());
    assert_eq!(reading.line(&page(), true, &now()), Some(first));
    assert_eq!(Reading::default().line(&page(), true, &now()), None, "what counts now needs no words");
}

#[test]
fn a_key_brings_back_what_the_line_offers_or_else_the_chosen_row() {
    let mut reading = Reading { open: true, selected: Some(2), ..Reading::default() };
    assert_eq!(reading.brings_back(&page(), true, 5), Some(2));
    assert_eq!(reading.brings_back(&page(), false, 5), None, "only for whoever may change it");
    reading.selected = Some(5);
    assert_eq!(reading.brings_back(&page(), true, 5), None, "it counts already");
    // What is on screen comes before a row that nobody looked at.
    (reading.selected, reading.looking) = (Some(2), Some(version(3)));
    assert_eq!(reading.brings_back(&page(), true, 5), Some(3));
    for (choices, brings) in [(vec![Choice::Undo(4)], 4), (vec![Choice::Look, Choice::Anyway(3)], 3)] {
        reading.notice = Some(told("", &choices));
        assert_eq!(reading.brings_back(&page(), true, 5), Some(brings));
    }
    // It could not be done, so the same key tries it again.
    reading.notice = Some(told("Your organization couldn’t be reached.", &[]));
    assert_eq!(reading.brings_back(&page(), true, 5), Some(3));
    // Rows that nobody sees are not brought back.
    let closed = Reading { selected: Some(2), ..Reading::default() };
    assert_eq!(closed.brings_back(&page(), true, 5), None);
}

/// What others never had of something that they read is not given to them by a
/// key either.
#[test]
fn no_key_brings_back_what_others_never_had() {
    let mut page = page();
    page.versions[2].only_here = true;
    let looking = |number: u64| Reading { looking: Some(version(number)), ..Reading::default() };
    assert_eq!((looking(3).brings_back(&page, true, 5), looking(4).brings_back(&page, true, 5)), (None, Some(4)));
    let chosen = Reading { open: true, selected: Some(3), ..Reading::default() };
    assert_eq!(chosen.brings_back(&page, true, 5), None);
    assert_eq!(looking(3).line(&page, true, &now()).unwrap().choices, [Choice::Current]);
}

#[test]
fn the_keys_walk_the_list_from_the_version_that_is_read() {
    let mut reading = Reading { open: true, ..Reading::default() };
    assert_eq!(reading.row(&page(), 4), Some(1), "it begins at what is read");
    for (to, number) in [(Move::Down, 3), (Move::Down, 2), (Move::Up, 3), (Move::First, 5), (Move::Last, 2)] {
        assert!(reading.go(&page(), 4, to));
        assert_eq!(reading.selected, Some(number));
    }
    assert!(!reading.go(&page(), 4, Move::Down), "the end of what is known");
    assert_eq!(reading.selected, Some(2));
    assert!(reading.go(&page(), 4, Move::First) && !reading.go(&page(), 4, Move::Up));
    // The chosen one is not in the list any more.
    reading.selected = Some(1);
    assert_eq!(reading.row(&page(), 4), None);
    assert!(reading.go(&page(), 4, Move::Down));
    assert_eq!(reading.selected, Some(5));
    assert!(!Reading::default().go(&VersionPage::default(), 4, Move::Down));
}

#[test]
fn the_arrows_know_which_versions_stand_around_the_one_that_is_read() {
    assert_eq!(around(&page(), 5), (Some(4), None));
    assert_eq!(around(&page(), 4), (Some(3), Some(5)));
    assert_eq!(around(&page(), 2), (None, Some(3)));
    // Numbers may be missing, and a version that is not in the list has its place too.
    let page = VersionPage { versions: [9, 7, 2].map(version).into(), current: 9, more: false };
    assert_eq!(around(&page, 7), (Some(2), Some(9)));
    assert_eq!(around(&page, 8), (Some(7), Some(9)));
    assert_eq!(around(&VersionPage::default(), 3), (None, None));
}
