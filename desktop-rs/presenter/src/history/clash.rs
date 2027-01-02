//! Two people changed the same words at once. Both texts stand beside each
//! other until the person chose one of them, and what they dropped comes back
//! when they ask for it.

use clarp_core::tr;
use clarp_core::versions::{Author, VersionPage};

use super::{Choice, Notice, name, who};
use crate::artifact_panel::compute_unified_diff;

// i18n-screen: artifact versions

/// One line of the two texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beside {
    Same(String),
    /// Where they are not the same. None: that text has nothing there.
    Apart { mine: Option<String>, theirs: Option<String> },
    /// Lines that are the same in both were left out.
    Gap,
}

/// Both texts, line by line, with what is the same around each difference.
/// Empty where they say the same.
pub fn beside(mine: &str, theirs: &str) -> Vec<Beside> {
    let (lines, ..) = compute_unified_diff(theirs, mine);
    // Nothing was left out before the first line of a text.
    let begins = lines.get(1).is_some_and(|line| line.line_no == "1");
    let mut rows = Vec::new();
    let (mut gone, mut new) = (Vec::new(), Vec::new());
    for line in lines.into_iter().skip(usize::from(begins)) {
        // Two characters in front of it say what became of it.
        let text = line.text.get(2..).unwrap_or_default().to_owned();
        match line.kind {
            "del" => gone.push(text),
            "add" => new.push(text),
            kind => {
                pair(&mut rows, &mut new, &mut gone);
                rows.push(if kind == "hunk" { Beside::Gap } else { Beside::Same(text) });
            }
        }
    }
    pair(&mut rows, &mut new, &mut gone);
    rows
}

/// What came in the place of something stands beside it.
fn pair(rows: &mut Vec<Beside>, mine: &mut Vec<String>, theirs: &mut Vec<String>) {
    let (mut mine, mut theirs) = (mine.drain(..), theirs.drain(..));
    loop {
        match (mine.next(), theirs.next()) {
            (None, None) => return,
            (mine, theirs) => rows.push(Beside::Apart { mine, theirs }),
        }
    }
}

/// What stands over the two texts: the person's own, and that of whoever
/// saved version `number`.
pub fn heads(page: &VersionPage, number: u64) -> (String, String) {
    let author = page.version(number).map(|version| &version.author);
    (yours(), somebodys(author).unwrap_or_else(|| name("", number)))
}

fn yours() -> String {
    // i18n: over the text that you wrote, beside the one that somebody else wrote at the same time
    tr!("version" => "Yours")
}

/// None for the person themselves, and where nobody knows who it was.
fn somebodys(author: Option<&Author>) -> Option<String> {
    match author {
        // i18n: over the text that somebody else wrote, beside your own; {} is a person
        Some(Author::Member(name)) => Some(tr!("{}’s", name)),
        Some(agent @ Author::Agent { .. }) => Some(who(agent)),
        _ => None,
    }
}

/// The person's own artifact and what others read of it were changed at the
/// same time. Both stay until the person decides. `theirs`: who made what
/// others read, once that is known.
pub fn others(theirs: Option<&Author>) -> Notice {
    let text = match theirs {
        // i18n: over an artifact of yours that somebody you share it with changed at the same time as you; {0} is that person, twice
        Some(Author::Member(name)) => tr!("{0} changed this too. Others read {0}’s version.", name),
        // i18n: over an artifact of yours that an agent changed at the same time as you; {} is the agent and whose it is, as “Milo (Ada’s agent)”
        Some(agent @ Author::Agent { .. }) => tr!("{} changed this too. Others read that version.", who(agent)),
        // i18n: over an artifact that you share, and that you changed in two places at the same time
        Some(Author::Me) => tr!("You changed this somewhere else too. Others read that version."),
        // i18n: over an artifact of yours that somebody you share it with changed at the same time as you, and nobody knows who
        _ => tr!("Somebody else changed this too. Others read their version."),
    };
    Notice { text, trouble: true, choices: vec![Choice::Mine, Choice::Theirs], stays: true }
}

/// What stands over the two texts of that. The number that theirs has there
/// says nothing to anybody here.
pub fn others_heads(theirs: Option<&Author>) -> (String, String) {
    // i18n: over the text of an artifact as the others have it, beside your own
    (yours(), somebodys(theirs).unwrap_or_else(|| tr!("What others read")))
}

/// The others' stands now, which is the newest version.
pub(super) fn taken(page: &VersionPage) -> String {
    match page.versions.first().map(|newest| &newest.author) {
        // i18n: others and you changed an artifact at the same time, and you let theirs stand; {} is the person who made it
        Some(Author::Member(name)) => tr!("This is {}’s version now", name),
        // i18n: others and you changed an artifact at the same time, and you let theirs stand; {} is the agent that made it and whose it is, as “Milo (Ada’s agent)”
        Some(agent @ Author::Agent { .. }) => tr!("This is now the version by {}", who(agent)),
        // i18n: others and you changed an artifact at the same time, and you let theirs stand
        _ => tr!("This is the other version now"),
    }
}

/// The person dropped what they wrote.
pub fn dropped() -> Notice {
    // i18n: after the person threw away what they had written in a text
    Notice { text: tr!("Your changes are dropped"), choices: vec![Choice::Draft], ..Notice::default() }
}
