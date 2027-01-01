//! Two people changed the same words at once: what is said of it, how both
//! texts stand beside each other, and that what was dropped comes back.

use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::history::Outcome;
use clarp_presenter::history::clash::{Beside, beside, dropped, heads};
use clarp_presenter::history::{Choice, Kept, notice};

fn page() -> VersionPage {
    let made_by = [Author::Member("bob".into()), Author::Agent { name: "agent-alice".into(), owner: None }, Author::Unknown, Author::Me];
    let versions = (1..=4).rev().zip(made_by).map(|(number, author)| Version { number, author, ..Version::default() }).collect();
    VersionPage { versions, current: 4, more: false }
}

/// The person may come back to it tomorrow, so nothing is said to be "just
/// now".
#[test]
fn whoever_saved_first_is_named_whenever_the_person_comes_back_to_it() {
    clarp_core::i18n::set_current("en");
    let told = |current: u64| notice(&Outcome::Clash { current, places: Vec::new() }, &page(), Kept::Shared);
    assert_eq!(told(4).text, "bob saved version 4 while you were writing.");
    assert_eq!(told(3).text, "agent-alice saved version 3 while you were writing.");
    assert_eq!(told(2).text, "Version 2 was saved while you were writing.");
    assert_eq!(told(1).text, "You saved version 1 somewhere else while you were writing.");
    assert_eq!(told(9).text, "Version 9 was saved while you were writing.");
    assert!(told(4).trouble && told(4).stays);
}

#[test]
fn each_text_says_whose_it_is() {
    clarp_core::i18n::set_current("en");
    let names = |number: u64| heads(&page(), number);
    assert_eq!(names(4), ("Yours".to_owned(), "bob’s".to_owned()));
    assert_eq!(names(3).1, "agent-alice’s");
    // Nobody is guessed, and both are not called "yours".
    assert_eq!((names(2).1, names(1).1, names(9).1), ("Version 2".to_owned(), "Version 1".to_owned(), "Version 9".to_owned()));
}

#[test]
fn what_was_dropped_can_be_taken_back() {
    clarp_core::i18n::set_current("en");
    let told = dropped();
    assert_eq!((told.text.as_str(), told.trouble, told.stays), ("Your changes are dropped", false, false));
    assert_eq!(told.choices, [Choice::Draft]);
    assert_eq!(told.choices[0].label(), "Undo");
}

fn same(line: &str) -> Beside {
    Beside::Same(line.to_owned())
}

fn apart(mine: Option<&str>, theirs: Option<&str>) -> Beside {
    Beside::Apart { mine: mine.map(str::to_owned), theirs: theirs.map(str::to_owned) }
}

#[test]
fn both_texts_stand_beside_each_other_where_they_differ() {
    let theirs = "# Herons\n\nThey wade.\nThey fish.\n\nThe end.";
    let mine = "# Herons\n\nThey wait.\n\nThe end.";
    let lines = [same("# Herons"), same(""), apart(Some("They wait."), Some("They wade.")), apart(None, Some("They fish.")), same(""), same("The end.")];
    assert_eq!(beside(mine, theirs), lines);
    // A line that only the person wrote.
    assert_eq!(beside("One\nTwo", "One"), [same("One"), apart(Some("Two"), None)]);
    // What begins like a mark of the comparison is kept as it was written.
    assert_eq!(beside("- one", "+ one"), [apart(Some("- one"), Some("+ one"))]);
    assert!(beside(mine, mine).is_empty());
}

/// Nobody reads a long text twice to find the two places.
#[test]
fn what_is_the_same_in_both_is_left_out_in_between() {
    let text = |first: &str, last: &str| {
        let between: Vec<String> = (1..=12).map(|number| format!("line {number}")).collect();
        format!("{first}\n{}\n{last}", between.join("\n"))
    };
    let lines = beside(&text("mine above", "mine below"), &text("theirs above", "theirs below"));
    assert_eq!(lines.first(), Some(&apart(Some("mine above"), Some("theirs above"))), "nothing was left out before it");
    assert_eq!(lines.last(), Some(&apart(Some("mine below"), Some("theirs below"))));
    assert_eq!(lines.iter().filter(|line| **line == Beside::Gap).count(), 1);
    assert_eq!(lines.len(), 2 + 1 + 4, "two lines around each: {lines:?}");
    // The first change is far down.
    let lines = beside("1\n2\n3\n4\n5\nmine", "1\n2\n3\n4\n5\ntheirs");
    assert_eq!(lines, [Beside::Gap, same("4"), same("5"), apart(Some("mine"), Some("theirs"))]);
}
