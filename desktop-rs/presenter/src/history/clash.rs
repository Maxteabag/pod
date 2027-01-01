//! Two people changed the same words at once. Both texts stand beside each
//! other until the person chose one of them, and what they dropped comes back
//! when they ask for it.

use clarp_core::tr;
use clarp_core::versions::{Author, VersionPage};

use super::{Choice, Notice, name};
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
    let theirs = match page.version(number).map(|version| &version.author) {
        // i18n: over the text that somebody else wrote, beside your own; {} is a person or an agent
        Some(Author::Member(name) | Author::Agent { name, .. }) => tr!("{}’s", name),
        _ => name("", number),
    };
    // i18n: over the text that you wrote, beside the one that somebody else wrote at the same time
    (tr!("version" => "Yours"), theirs)
}

/// The person dropped what they wrote.
pub fn dropped() -> Notice {
    // i18n: after the person threw away what they had written in a text
    Notice { text: tr!("Your changes are dropped"), choices: vec![Choice::Draft], ..Notice::default() }
}
