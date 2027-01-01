//! The same artifact as it reads here and as others read it. Its files have
//! other names there and some of it was left out, which are no changes that
//! anybody made. So what the two are compared by says it as it stands here.

use std::ops::Range;

use clarp_core::media::media_asset_id;

/// What people write in an artifact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wording {
    pub title: String,
    pub summary: String,
    pub label: String,
    pub text: String,
}

/// Where a file of an organization is.
const FILE: &str = "/v1/media/";
/// What stands where something was left out, up to its kind.
const LEFT_OUT: &str = "[REDACTED:";
/// Is left out with all its lines.
const KEY: &str = "[REDACTED:PRIVATE_KEY]";
/// More pairs of lines than this are not compared.
const MANY: usize = 250_000;

/// One's own and the others', as they are held against each other. What is
/// not the text stands over it where the two differ. `before` is what they
/// had when both began: a line that nobody there has changed since reads as
/// it does here.
pub fn both(mine: &Wording, theirs: &Wording, before: Option<&Wording>) -> (String, String) {
    let pair = |part: fn(&Wording) -> &String| {
        let theirs = part(theirs);
        (part(mine).clone(), before.map_or_else(|| theirs.clone(), |before| as_here(part(mine), theirs, part(before))))
    };
    let (mut here, mut there) = (String::new(), String::new());
    for (mine, theirs) in [pair(|all| &all.title), pair(|all| &all.summary), pair(|all| &all.label)] {
        if mine != theirs {
            for (text, line) in [(&mut here, mine), (&mut there, theirs)] {
                if !line.is_empty() {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        }
    }
    let (mine, theirs) = pair(|all| &all.text);
    for (over, text) in [(&mut here, mine), (&mut there, theirs)] {
        if !over.is_empty() {
            over.push('\n');
        }
        over.push_str(&text);
    }
    (here, there)
}

/// Nobody would see a difference between the two texts.
pub fn is_same_text(mine: &Wording, theirs: &Wording, before: Option<&Wording>) -> bool {
    mine.text == before.map_or_else(|| theirs.text.clone(), |before| as_here(&mine.text, &theirs.text, &before.text))
}

fn as_here(mine: &str, theirs: &str, before: &str) -> String {
    let [mine, theirs, before] = [mine, theirs, before].map(|text| text.split('\n').collect::<Vec<_>>());
    let unchanged = aligned(&theirs, &before, |there, before| there == before);
    let here = aligned(&before, &mine, reads_as);
    let stands = |line: &str, at: Option<usize>| -> Option<Range<usize>> {
        let at = at.filter(|_| line.contains(FILE) || line.contains(LEFT_OUT))?;
        if let Some(own) = here[at] {
            return Some(own..own + 1);
        }
        // Several lines were left out as one: all between those around it.
        let from = if at == 0 { 0 } else { here[at - 1]? + 1 };
        let to = if at + 1 == here.len() { mine.len() } else { here[at + 1]? };
        (line.contains(KEY) && from < to).then_some(from..to)
    };
    let lines = theirs.iter().zip(unchanged).map(|(line, at)| stands(line, at).map_or_else(|| (*line).to_owned(), |own| mine[own].join("\n")));
    lines.collect::<Vec<_>>().join("\n")
}

/// Whether a line that others read can be this one of one's own.
fn reads_as(there: &str, here: &str) -> bool {
    if there == here {
        return true;
    }
    let (mut there, mut here) = (there, here);
    let mut differs = false;
    while let Some((at, what, after)) = differently(there) {
        let Some(rest) = here.strip_prefix(&there[..at]) else { return false };
        there = &there[after..];
        // Up to where the two say the same again.
        let same = differently(there).map_or(there, |(next, ..)| &there[..next]);
        let ends = if same.len() == there.len() {
            rest.len().checked_sub(same.len()).filter(|ends| rest.ends_with(same) && *ends > 0)
        } else {
            rest.match_indices(same).map(|(ends, _)| ends).find(|ends| *ends > 0)
        };
        let Some(ends) = ends.filter(|ends| what.could_be(&rest[..*ends])) else { return false };
        here = &rest[ends..];
        differs = true;
    }
    differs && there == here
}

/// What a line has in place of what stands here.
enum Instead<'a> {
    File,
    /// What was left out, by its kind.
    Mark(&'a str),
}

impl Instead<'_> {
    /// A mark alone on its line would stand for any line at all, so what
    /// stands here has to look like its kind.
    fn could_be(&self, here: &str) -> bool {
        let one_word = !here.contains(char::is_whitespace);
        match self {
            Self::File => one_word && names_a_file(here),
            Self::Mark("EMAIL") => one_word && here.contains('@'),
            Self::Mark("PHONE") => {
                let digits = here.chars().filter(char::is_ascii_digit).count();
                digits >= 6 && here.chars().all(|one| one.is_ascii_digit() || " +-().".contains(one) || one == '\u{a0}')
            }
            Self::Mark("LOCAL_PATH") => here.contains(['/', '\\']),
            Self::Mark("PRIVATE_KEY") => false,
            Self::Mark(_) => one_word && here.len() >= 8,
        }
    }
}

/// A text can name a file of this computer in more than one way, also with
/// the computer before it.
fn names_a_file(address: &str) -> bool {
    let id = media_asset_id(address).or_else(|| address.rsplit_once("/media/").map(|(_, id)| id));
    id.is_some_and(|id| !id.is_empty() && id.chars().all(is_of_an_id))
}

fn is_of_an_id(one: char) -> bool {
    one.is_ascii_alphanumeric() || one == '_' || one == '-'
}

/// The first of them in a line: where it begins, what it is, and where it
/// ends.
fn differently(line: &str) -> Option<(usize, Instead<'_>, usize)> {
    let file = line.find(FILE).map(|at| {
        let id = &line[at + FILE.len()..];
        let long = id.find(|one| !is_of_an_id(one)).unwrap_or(id.len());
        (at, Instead::File, at + FILE.len() + long)
    });
    let mark = line.find(LEFT_OUT).and_then(|at| {
        let kind = &line[at + LEFT_OUT.len()..];
        let long = kind.find(']')?;
        Some((at, Instead::Mark(&kind[..long]), at + LEFT_OUT.len() + long + 1))
    });
    [file, mark].into_iter().flatten().min_by_key(|(at, ..)| *at)
}

/// For every line of `a` the one of `b` that it is, for as many of them as
/// there can be in their order.
fn aligned(a: &[&str], b: &[&str], same: impl Fn(&str, &str) -> bool) -> Vec<Option<usize>> {
    let begin = a.iter().zip(b).take_while(|(a, b)| same(a, b)).count();
    let end = a[begin..].iter().rev().zip(b[begin..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
    let mut found: Vec<Option<usize>> = (0..a.len()).map(|at| (at < begin).then_some(at)).collect();
    for back in 1..=end {
        found[a.len() - back] = Some(b.len() - back);
    }
    let (rows, columns) = (a.len() - end - begin, b.len() - end - begin);
    if rows.saturating_mul(columns) > MANY {
        return found;
    }
    let is_same = |row: usize, column: usize| same(a[begin + row], b[begin + column]);
    // How many follow from there on.
    let stride = columns + 1;
    let mut follow = vec![0_u32; (rows + 1) * stride];
    for row in (0..rows).rev() {
        for column in (0..columns).rev() {
            let at = row * stride + column;
            follow[at] = if is_same(row, column) { follow[at + stride + 1] + 1 } else { follow[at + stride].max(follow[at + 1]) };
        }
    }
    let (mut row, mut column) = (0, 0);
    while row < rows && column < columns {
        let at = row * stride + column;
        if is_same(row, column) {
            found[begin + row] = Some(begin + column);
            (row, column) = (row + 1, column + 1);
        } else if follow[at + stride] >= follow[at + 1] {
            row += 1;
        } else {
            column += 1;
        }
    }
    found
}
