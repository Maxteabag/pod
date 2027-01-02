//! The versions of an artifact in words: who made each and when, which one is
//! looked at, and what came of bringing one back.

use chrono::{DateTime, TimeZone, Utc};
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::history::{HistoryProblem, Outcome};
use clarp_presenter::history::{Choice, Compared, Kept, Kind, Maker, bar, compared, edited, looked, maker, name, notice, rows, why};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 18, 0, 0).unwrap()
}

fn at(day: u32, hour: u32) -> i64 {
    Utc.with_ymd_and_hms(2026, 12, day, hour, 5, 0).unwrap().timestamp_millis()
}

fn member(name: &str) -> Author {
    Author::Member(name.into())
}

fn agent(name: &str, owner: Option<&str>) -> Author {
    Author::Agent { name: name.into(), owner: owner.map(str::to_owned) }
}

fn version(number: u64, author: Author) -> Version {
    Version { number, author, at_ms: at(20 + number as u32, 9), ..Default::default() }
}

/// alice, then alice's agent, then bob, who brought the first back today.
fn page() -> VersionPage {
    let versions = vec![
        Version { restored_from: Some(1), ..version(4, member("bob")) },
        Version { summary: "Both boats are in it.".into(), label: "v2".into(), ..version(3, agent("agent-alice", None)) },
        version(2, Author::Unknown),
        Version { label: "v1".into(), ..version(1, Author::Me) },
    ];
    VersionPage { versions, current: 4, more: false }
}

/// A time is written with a narrow space before AM and PM.
fn plain(text: &str) -> String {
    text.replace('\u{202f}', " ")
}

fn made_by(name: &str, whose: &str, kind: Kind) -> Maker {
    Maker { name: name.into(), whose: whose.into(), kind }
}

#[test]
fn whoever_made_a_version_is_named_and_nobody_is_guessed() {
    assert_eq!(maker(&Author::Me), made_by("You", "", Kind::Person));
    assert_eq!(maker(&member("bob")), made_by("bob", "", Kind::Person));
    assert_eq!(maker(&agent("agent-bob", Some("bob"))), made_by("agent-bob", "bob’s agent", Kind::Agent));
    assert_eq!(maker(&agent("agent-alice", None)), made_by("agent-alice", "Your agent", Kind::Agent));
    // Its owner is not named, so nobody is said to be.
    assert_eq!(maker(&agent("agent-bob", Some(" "))), made_by("agent-bob", "", Kind::Agent));
    assert_eq!(maker(&Author::Unknown), made_by("Unknown", "", Kind::Unknown));
}

#[test]
fn a_version_has_a_number_and_what_its_maker_called_it_stands_before_it() {
    assert_eq!(name("", 5), "Version 5");
    assert_eq!(name("v2", 5), "v2, version 5");
}

#[test]
fn the_list_says_who_made_what_when_and_which_one_counts() {
    let rows = rows(&page(), 0, true, &now());
    let when: Vec<_> = rows.iter().map(|row| plain(&row.when)).collect();
    let names: Vec<_> = rows.iter().zip(&when).map(|(row, when)| (row.name.as_str(), row.maker.name.as_str(), when.as_str())).collect();
    assert_eq!(names, [
        ("Version 4", "bob", "9:05 AM"),
        ("v2, version 3", "agent-alice", "Dec 23, 9:05 AM"),
        ("Version 2", "Unknown", "Dec 22, 9:05 AM"),
        ("v1, version 1", "You", "Dec 21, 9:05 AM"),
    ]);
    assert_eq!(rows[0].note, "Restored from version 1");
    assert_eq!((rows[1].note.as_str(), rows[1].summary.as_str(), rows[1].maker.whose.as_str()), ("", "Both boats are in it.", "Your agent"));
    // The one that counts is marked, shown, and can't be brought back.
    assert_eq!(rows.iter().map(|row| (row.current, row.shown, row.can_restore)).collect::<Vec<_>>(), [
        (true, true, false), (false, false, true), (false, false, true), (false, false, true),
    ]);
    // All of it is read out, whoever can't see the rows.
    assert_eq!(plain(&rows[0].spoken), "Version 4, bob, 9:05 AM, Current, Restored from version 1");
    assert_eq!(plain(&rows[1].spoken), "v2, version 3, agent-alice, Your agent, Dec 23, 9:05 AM, Both boats are in it.");
}

#[test]
fn an_older_version_is_looked_at_and_whoever_may_only_look_brings_none_back() {
    let looking = rows(&page(), 3, true, &now());
    assert_eq!(looking.iter().map(|row| row.shown).collect::<Vec<_>>(), [false, true, false, false]);
    assert!(looking[0].current);
    assert!(rows(&page(), 3, false, &now()).iter().all(|row| !row.can_restore));
}

/// Of what is shared, a version that the others never had. To bring it back
/// would give it to them.
#[test]
fn a_version_that_only_its_owner_has_says_so_and_stays_theirs() {
    let only = |number: u64| Version { only_here: true, ..version(number, Author::Me) };
    let said = |page: &VersionPage| rows(page, 0, true, &now()).into_iter().map(|row| (row.note, row.can_restore)).collect::<Vec<_>>();
    let note = "Only you can see this version".to_owned();
    let versions = vec![version(3, Author::Member("bob".into())), Version { restored_from: Some(1), ..only(2) }, only(1)];
    let shared = VersionPage { versions, current: 3, more: false };
    assert_eq!(said(&shared), [(String::new(), false), (format!("Restored from version 1\n{note}"), false), (note, false)]);
    let over = looked(&shared, shared.version(2).unwrap(), true, &now());
    assert_eq!((over.text.as_str(), over.choices.as_slice()), ("Version 2, You, Dec 22. Only you can see this version.", [Choice::Current].as_slice()));
    // To take back what was done would give it to them too.
    let told = |before: u64| notice(&Outcome::Restored { number: 3, before }, &shared, Kept::Own).choices;
    assert_eq!((told(2), told(3)), (Vec::new(), vec![Choice::Undo(3)]));
    // The one that counts is on its way to them, or its line asks about it.
    let sent = VersionPage { versions: vec![only(4), version(3, Author::Member("bob".into()))], current: 4, more: false };
    assert_eq!(said(&sent), [(String::new(), false), (String::new(), true)]);

    // As long as they have none of it there is nothing to keep from them.
    let waits = VersionPage { versions: vec![only(2), only(1)], current: 2, more: false };
    assert_eq!(said(&waits), [(String::new(), false), (String::new(), true)]);
    let over = looked(&waits, waits.version(1).unwrap(), true, &now());
    assert_eq!((over.text.as_str(), over.choices.as_slice()), ("Version 1, You, Dec 21", [Choice::Restore(1), Choice::Current].as_slice()));
}

/// Somebody made a version while the list was read: the newest that is known
/// is not the one that counts.
#[test]
fn a_version_that_is_not_in_the_list_yet_is_said_of_nobody() {
    let late = VersionPage { current: 5, ..page() };
    let rows = rows(&late, 0, true, &now());
    assert!(rows.iter().all(|row| !row.current && !row.shown && row.can_restore));
}

#[test]
fn the_line_over_an_older_version_says_which_it_is() {
    let page = page();
    assert_eq!(bar(page.version(3).unwrap(), &now()), "v2, version 3, agent-alice (your agent), Dec 23");
    assert_eq!(bar(page.version(1).unwrap(), &now()), "v1, version 1, You, Dec 21");
    // From before anybody wrote down who.
    assert_eq!(bar(&version(2, Author::Unknown), &now()), "Version 2, Unknown, Dec 22");
    // Nothing but its number is known yet: who made it is not unknown, it was
    // not read.
    assert_eq!(bar(&Version { number: 2, ..Default::default() }, &now()), "Version 2");
}

/// It stands there for as long as the version does, with the way back.
#[test]
fn an_older_version_can_be_brought_back_from_the_line_over_it() {
    let page = page();
    let over = looked(&page, page.version(3).unwrap(), true, &now());
    assert_eq!((over.text.as_str(), over.trouble, over.stays), ("v2, version 3, agent-alice (your agent), Dec 23", false, true));
    assert_eq!(over.choices, [Choice::Restore(3), Choice::Current]);
    assert_eq!(over.choices.iter().map(Choice::label).collect::<Vec<_>>(), ["Restore", "Current version"]);
    // Whoever may only look is not even told of it.
    assert_eq!(looked(&page, page.version(3).unwrap(), false, &now()).choices, [Choice::Current]);
    // What is told once something was done can be put away.
    assert!(!notice(&Outcome::Restored { number: 3, before: 7 }, &page, Kept::Own).stays);
}

#[test]
fn two_versions_are_compared_in_words_and_numbers() {
    let versions = Compared::Versions { from: 2, to: 3 };
    assert_eq!(compared(versions, 5, 1), ("From version 2 to version 3".to_owned(), "+5 −1".to_owned()));
    assert_eq!(compared(versions, 0, 0), ("Version 3 says the same as version 2".to_owned(), String::new()));
    // What the person wrote is in no version yet.
    assert_eq!(compared(Compared::Draft { from: 3 }, 1, 0), ("Not saved, compared with version 3".to_owned(), "+1 −0".to_owned()));
    assert_eq!(compared(Compared::Draft { from: 3 }, 0, 0), ("Nothing was changed".to_owned(), String::new()));
    // A text that has no versions, as a message.
    assert_eq!(compared(Compared::Draft { from: 0 }, 2, 2), ("Not saved".to_owned(), "+2 −2".to_owned()));
}

#[test]
fn what_was_brought_back_can_be_taken_back() {
    let told = notice(&Outcome::Restored { number: 3, before: 7 }, &page(), Kept::Shared);
    assert_eq!((told.text.as_str(), told.trouble), ("Version 3 restored", false));
    assert_eq!(told.choices, [Choice::Undo(7)]);
    assert_eq!(told.choices[0].label(), "Undo");
    // There was nothing before it that is known.
    assert!(notice(&Outcome::Restored { number: 3, before: 0 }, &page(), Kept::Shared).choices.is_empty());
    let same = notice(&Outcome::Same { number: 3 }, &page(), Kept::Shared);
    assert_eq!((same.text.as_str(), same.choices.len()), ("The newest version says the same already.", 0));
}

#[test]
fn whoever_was_first_is_named_and_the_person_decides() {
    let outrun = |current: u64| notice(&Outcome::Outrun { number: 1, current }, &page(), Kept::Shared);
    let told = outrun(4);
    assert_eq!(told.text, "bob saved version 4 just now.");
    assert_eq!(told.choices, [Choice::Look, Choice::Anyway(1)]);
    assert_eq!(told.choices.iter().map(Choice::label).collect::<Vec<_>>(), ["Look first", "Restore anyway"]);
    assert_eq!(outrun(3).text, "agent-alice (your agent) saved version 3 just now.");
    assert_eq!(outrun(1).text, "You saved version 1 just now.");
    // Nobody knows who, or it could not be read.
    assert_eq!(outrun(2).text, "Version 2 was saved just now.");
    assert_eq!(outrun(9).text, "Version 9 was saved just now.");
}

/// Both changed the same words. Neither text is gone before the person decides.
#[test]
fn where_both_changed_the_same_words_the_person_chooses() {
    let clash = notice(&Outcome::Clash { current: 4, places: vec!["content".into()] }, &page(), Kept::Shared);
    assert_eq!((clash.text.as_str(), clash.trouble), ("bob saved version 4 while you were writing.", true));
    assert_eq!(clash.choices, [Choice::Mine, Choice::Theirs]);
    assert_eq!(clash.choices.iter().map(Choice::label).collect::<Vec<_>>(), ["Keep mine", "Take theirs"]);
    assert!(clash.stays, "it waits for an answer");
}

#[test]
fn a_saved_change_says_with_whose_it_was_put_together() {
    let saved = |with: Option<u64>| notice(&Outcome::Saved { current: 4, with }, &page(), Kept::Shared).text;
    assert_eq!(saved(None), "Saved as version 4");
    assert_eq!(saved(Some(4)), "Merged with bob’s changes");
    assert_eq!(saved(Some(3)), "Merged with changes by agent-alice (your agent)");
    assert_eq!(saved(Some(1)), "Merged with your changes from another place");
    assert_eq!(saved(Some(2)), "Merged with newer changes");
}

#[test]
fn why_something_could_not_be_done_is_said_in_words() {
    assert_eq!(why(&HistoryProblem::Unreachable, Kept::Shared), "Your organization couldn’t be reached. Check your connection and try again.");
    assert_eq!(why(&HistoryProblem::Unreachable, Kept::Own), "Not connected to its computer");
    assert_eq!(why(&HistoryProblem::Lost, Kept::Own), "This version isn’t there any more.");
    assert_eq!(why(&HistoryProblem::Closed, Kept::Shared), "No longer shared with you");
    assert_eq!(why(&HistoryProblem::Closed, Kept::Own), "This isn’t there any more.");
    assert_eq!(why(&HistoryProblem::Said("Not today.".into()), Kept::Own), "Not today.");
    let told = notice(&Outcome::Failed(HistoryProblem::Lost), &page(), Kept::Own);
    assert_eq!((told.text.as_str(), told.trouble, told.choices.len()), ("This version isn’t there any more.", true, 0));
}

#[test]
fn the_quiet_line_beside_the_title_says_who_changed_it_last() {
    assert_eq!(edited(&member("bob")), "Edited by bob");
    // An agent can be called like a person, and is not taken for one.
    assert_eq!(edited(&agent("bob", Some("bob"))), "Edited by bob (bob’s agent)");
    assert_eq!(edited(&agent("agent-alice", None)), "Edited by agent-alice (your agent)");
    assert_eq!(edited(&agent("agent-bob", Some(" "))), "Edited by agent-bob (an agent)");
    assert_eq!(edited(&Author::Me), "Edited by you");
    assert_eq!(edited(&Author::Unknown), "Edited");
}
