//! Two people changed the same words at once: what is said of it, how both
//! texts stand beside each other, and that what was dropped comes back.

use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::history::Outcome;
use clarp_presenter::history::clash::{Beside, beside, dropped, heads, others, others_heads};
use clarp_presenter::history::wording::{Wording, both, is_same_text};
use clarp_presenter::history::{Choice, Compared, Kept, compared, notice};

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
    assert_eq!(told(3).text, "agent-alice (your agent) saved version 3 while you were writing.");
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
    assert_eq!(names(3).1, "agent-alice (your agent)");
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

// ---- one's own artifact, and what others made of it at the same time

#[test]
fn who_changed_ones_own_too_is_named_and_what_others_read() {
    clarp_core::i18n::set_current("en");
    let asked = |author: Option<Author>| others(author.as_ref());
    let bob = asked(Some(Author::Member("bob".into())));
    assert_eq!(bob.text, "bob changed this too. Others read bob’s version.");
    assert_eq!((bob.choices.as_slice(), bob.trouble, bob.stays), ([Choice::Mine, Choice::Theirs].as_slice(), true, true));
    let agent = Author::Agent { name: "agent-bob".into(), owner: Some("bob".into()) };
    assert_eq!(asked(Some(agent)).text, "agent-bob (bob’s agent) changed this too. Others read that version.");
    assert_eq!(asked(Some(Author::Me)).text, "You changed this somewhere else too. Others read that version.");
    // It is asked for who it was, or nobody wrote it down.
    for unknown in [None, Some(Author::Unknown)] {
        assert_eq!(asked(unknown).text, "Somebody else changed this too. Others read their version.");
    }
    assert_eq!(others_heads(Some(&Author::Member("bob".into()))), ("Yours".to_owned(), "bob’s".to_owned()));
    // Their number says nothing to anybody here.
    assert_eq!(others_heads(None).1, "What others read");
    assert_eq!(others_heads(Some(&Author::Me)).1, "What others read");
}

#[test]
fn what_was_chosen_is_told_with_whose_it_is() {
    clarp_core::i18n::set_current("en");
    let told = |mine: bool, waits: bool, page: &VersionPage| notice(&Outcome::Decided { mine, waits, before: 3 }, page, Kept::Own);
    assert_eq!(told(true, false, &page()).text, "Others read your version now");
    assert_eq!(told(true, true, &page()).text, "Your version stays, but it isn’t sent yet.");
    assert_eq!(told(false, false, &page()).text, "This is bob’s version now");
    let agent = Author::Agent { name: "agent-bob".into(), owner: Some("bob".into()) };
    let theirs = VersionPage { versions: vec![Version { number: 4, author: agent, ..Version::default() }], ..page() };
    assert_eq!(told(false, false, &theirs).text, "This is now the version by agent-bob (bob’s agent)");
    let nobody = VersionPage { versions: vec![Version { number: 4, ..Version::default() }], ..page() };
    assert_eq!(told(false, false, &nobody).text, "This is the other version now");
    assert!(!told(true, false, &page()).trouble && !told(true, false, &page()).stays);
    assert!(told(true, false, &page()).choices.is_empty());
}

fn wording(title: &str, text: &str) -> Wording {
    Wording { title: title.into(), summary: "Where to count.".into(), label: String::new(), text: text.into() }
}

/// A file has one name here and another there, and what was left out there
/// still stands here. Nobody changed those lines.
#[test]
fn what_only_reads_differently_there_is_no_difference() {
    let mine = wording("Plan", "![Map](/media/asset_7)\nMail bob@example.test first.\nStart at dusk.\nEnd.");
    let before = wording("Plan", "![Map](/v1/media/med_7)\nMail [REDACTED:EMAIL] first.\nStart at dawn.\nEnd.");
    let theirs = wording("Plan", "![Map](/v1/media/med_7)\nMail [REDACTED:EMAIL] first.\nStart at noon.\nEnd.");
    let (here, there) = both(&mine, &theirs, Some(&before));
    assert_eq!(here, mine.text);
    assert_eq!(there, "![Map](/media/asset_7)\nMail bob@example.test first.\nStart at noon.\nEnd.");

    // An agent may write its name in another way, or its computer before it.
    for name in ["pod-media://asset/asset_7", "https://host.example.test/media/asset_7", "/orgs/org_alpha/artifacts/art_2/media/med_3"] {
        let mine = wording("Plan", &mine.text.replace("/media/asset_7", name));
        assert_eq!(both(&mine, &theirs, Some(&before)).1, there.replace("/media/asset_7", name), "{name}");
    }

    // Another picture is another one, though it has the same words beside it.
    let other = wording("Plan", "![Map](/v1/media/med_9)\nMail [REDACTED:EMAIL] first.\nStart at noon.\nEnd.");
    assert!(both(&mine, &other, Some(&before)).1.starts_with("![Map](/v1/media/med_9)\nMail bob@example.test first.\n"));
    // Without what both had before nobody can tell, so nothing is hidden.
    assert_eq!(both(&mine, &theirs, None).1, theirs.text);
}

/// A line that says nothing but what was left out reads like the own one only
/// where that could have been left out.
#[test]
fn what_was_left_out_is_known_by_its_kind() {
    let there = |mine: &str, before: &str| both(&wording("Plan", mine), &wording("Plan", before), Some(&wording("Plan", before))).1;
    for (mark, own) in [
        ("[REDACTED:EMAIL]", "bob@example.test"), ("[REDACTED:PHONE]", "+47 00 00 00 00"), ("[REDACTED:LOCAL_PATH]", "/home/alice/plan.md"),
        ("Bearer [REDACTED:TOKEN]", "Bearer abcdefgh12345678"), ("[REDACTED:ORG_INVITATION]", "pod://org-join?org_id=org_alpha"),
    ] {
        assert_eq!(there(&format!("Ask:\n{own}\nEnd."), &format!("Ask:\n{mark}\nEnd.")), format!("Ask:\n{own}\nEnd."), "{mark}");
        // The person took that line out since.
        assert_eq!(there("Ask:\nEnd.", &format!("Ask:\n{mark}\nEnd.")), format!("Ask:\n{mark}\nEnd."), "{mark}");
    }
    // A key is left out with all of its lines.
    let key = "-----BEGIN KEY-----\nabc\ndef\n-----END KEY-----";
    assert_eq!(there(&format!("Key:\n{key}\nEnd."), "Key:\n[REDACTED:PRIVATE_KEY]\nEnd."), format!("Key:\n{key}\nEnd."));
    assert_eq!(there(key, "[REDACTED:PRIVATE_KEY]"), key);
    // What somebody wrote there since stands as they wrote it.
    let (before, theirs) = ("Mail [REDACTED:EMAIL] first.", "Mail [REDACTED:EMAIL] last.");
    let (_, there) = both(&wording("Plan", "Mail bob@example.test first."), &wording("Plan", theirs), Some(&wording("Plan", before)));
    assert_eq!(there, theirs);
}

/// The title and the summary stand over the texts only where they differ.
#[test]
fn another_title_is_a_difference_too() {
    let (mine, theirs) = (wording("Count plan", "One boat."), wording("Plan B", "One boat."));
    assert_eq!(both(&mine, &theirs, None), ("Count plan\n\nOne boat.".to_owned(), "Plan B\n\nOne boat.".to_owned()));
    // What one of them doesn't have at all is no line there.
    let labelled = Wording { label: "v2".into(), summary: "Where to count first.".into(), ..wording("Count plan", "One boat.") };
    let (here, there) = both(&mine, &labelled, None);
    assert_eq!(beside(&here, &there), [
        apart(Some("Where to count."), Some("Where to count first.")), apart(None, Some("v2")), same(""), same("One boat."),
    ]);
    assert_eq!(both(&mine, &mine, None), ("One boat.".to_owned(), "One boat.".to_owned()));
    // What was left out of a summary is no change of it.
    let summary = |text: &str| Wording { summary: text.into(), ..wording("Count plan", "One boat.") };
    let (own, sent) = (summary("For bob@example.test"), summary("For [REDACTED:EMAIL]"));
    assert_eq!(both(&own, &sent, Some(&sent)), ("One boat.".to_owned(), "One boat.".to_owned()));
}

/// Whoever takes the others' version is offered their own text back only
/// where it says something else.
#[test]
fn the_texts_alone_are_compared_too() {
    let (mine, before) = (wording("Plan", "Mail bob@example.test first."), wording("Plan", "Mail [REDACTED:EMAIL] first."));
    assert!(is_same_text(&mine, &wording("Plan B", "Mail [REDACTED:EMAIL] first."), Some(&before)), "only the title is another one");
    assert!(!is_same_text(&mine, &wording("Plan", "Mail [REDACTED:EMAIL] last."), Some(&before)));
    assert!(!is_same_text(&mine, &before, None), "nobody can tell without what both had");
}

#[test]
fn what_is_compared_with_the_others_says_so() {
    clarp_core::i18n::set_current("en");
    assert_eq!(compared(Compared::Others, 2, 1), ("Compared with what others read".to_owned(), "+2 −1".to_owned()));
    assert_eq!(compared(Compared::Others, 0, 0), ("Others read the same".to_owned(), String::new()));
}
