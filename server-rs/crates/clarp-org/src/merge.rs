//! Two versions of a text that were written from the same one, made into one text.
//!
//! What only one of them changed is taken over, and what both changed alike is taken once. Where
//! both changed the same lines, each in its own way, nothing is decided here: [`lines`] answers
//! `None`. It is arithmetic: no model reads or writes any of it.

use std::collections::HashMap;
use std::ops::Range;

/// How many parts two texts may differ by before they are taken to be two texts, and not two
/// versions of one. The work, and what is held in memory for it, grow with the square of it.
const APART_MOST: usize = 2_000;
/// What stands where something was taken out of a text begins with one of these, and ends with a
/// bracket.
const TAKEN_OUT: [&str; 2] = ["[REDACTED:", "Bearer [REDACTED:"];

/// Merges by line. `None` where both changed the same lines.
pub fn lines(base: &str, one: &str, other: &str) -> Option<String> {
    together(base, one, other, false)
}

/// Merges by line, and where both changed the same lines those of `one` stand. `None` where the
/// texts have too little in common to be compared.
pub(crate) fn lines_over(base: &str, one: &str, other: &str) -> Option<String> {
    together(base, one, other, true)
}

fn together(base: &str, one: &str, other: &str, one_stands: bool) -> Option<String> {
    if one == other || other == base {
        return Some(one.to_owned());
    }
    if one == base {
        return Some(other.to_owned());
    }
    let mut names = Names::default();
    let (base, one, other) = (names.known(base), names.known(one), names.known(other));
    let (in_one, in_other) = (
        kept(&base.names, &one.names)?,
        kept(&base.names, &other.names)?,
    );
    let mut text = String::with_capacity(one.text.len().max(other.text.len()));
    let (mut at, mut at_one, mut at_other) = (0, 0, 0);
    loop {
        // What stands in all three, up to the next place where one of them differs.
        while at < base.names.len() && in_one[at] == Some(at_one) && in_other[at] == Some(at_other)
        {
            text.push_str(base.span(at, at + 1));
            (at, at_one, at_other) = (at + 1, at_one + 1, at_other + 1);
        }
        // From there on to the next line all three have again.
        let next = (at..base.names.len()).find_map(|next| {
            let (one, other) = (in_one[next]?, in_other[next]?);
            Some((next, one, other))
        });
        let ends = (base.names.len(), one.names.len(), other.names.len());
        let (to, to_one, to_other) = next.unwrap_or(ends);
        if (at, at_one, at_other) == ends {
            return Some(text);
        }
        let was = base.span(at, to);
        let (a, b) = (one.span(at_one, to_one), other.span(at_other, to_other));
        if a == b || b == was || (one_stands && a != was) {
            text.push_str(a);
        } else if a == was {
            text.push_str(b);
        } else {
            return None;
        }
        (at, at_one, at_other) = (to, to_one, to_other);
    }
}

/// What is another in a text than it was: the lines that went, each after `- `, and those that came,
/// each after `+ `, place by place. `None` where the two have nothing in common, or too little to
/// be compared: then all of it is new.
pub fn changed_lines(before: &str, after: &str) -> Option<String> {
    let ended = |text: &str| format!("{}\n", text.trim_end_matches('\n'));
    let (before, after) = (ended(before), ended(after));
    let mut names = Names::default();
    let (old, new) = (names.known(&before), names.known(&after));
    let places = kept(&old.names, &new.names)?;
    let stays = |(was, now): (usize, Option<usize>)| Some((was, now?));
    let stays: Vec<(usize, usize)> = places.into_iter().enumerate().filter_map(stays).collect();
    let written = |(was, _): &(usize, usize)| !old.span(*was, *was + 1).trim().is_empty();
    if !stays.iter().any(written) {
        return None;
    }
    let mut changed = String::new();
    let (mut from, mut from_new) = (0, 0);
    for (was, now) in stays
        .into_iter()
        .chain([(old.names.len(), new.names.len())])
    {
        let (gone, came) = (old.span(from, was), new.span(from_new, now));
        if !changed.is_empty() && !(gone.is_empty() && came.is_empty()) {
            changed.push('\n');
        }
        for (mark, lines) in [("- ", gone), ("+ ", came)] {
            for line in lines.lines() {
                changed.push_str(mark);
                changed.push_str(line);
                changed.push('\n');
            }
        }
        (from, from_new) = (was + 1, now + 1);
    }
    Some(changed)
}

/// Where something stands in one text, and where the same stands in the other.
pub(crate) type Pair = (Range<usize>, Range<usize>);

/// What of `before` still stands in `after`, in order: whole lines, and between them the words
/// of those that were changed.
pub(crate) fn still_there(before: &str, after: &str) -> Vec<Pair> {
    let mut found = Vec::new();
    let (mut from, mut from_after) = (0, 0);
    let ends = (before.len()..before.len(), after.len()..after.len());
    for (line, line_after) in in_both(before, after, written_lines)
        .into_iter()
        .chain([ends])
    {
        let between = &before[from..line.start];
        let between_after = &after[from_after..line_after.start];
        for (word, word_after) in in_both(between, between_after, words) {
            found.push((
                from + word.start..from + word.end,
                from_after + word_after.start..from_after + word_after.end,
            ));
        }
        (from, from_after) = (line.end, line_after.end);
        if !line.is_empty() {
            found.push((line, line_after));
        }
    }
    found
}

fn in_both<'a>(before: &'a str, after: &'a str, parts: fn(&str) -> Vec<Range<usize>>) -> Vec<Pair> {
    let (old, new) = (parts(before), parts(after));
    let mut known: HashMap<&str, u32> = HashMap::new();
    let mut numbered = |text: &'a str, parts: &[Range<usize>]| -> Vec<u32> {
        let mut numbers = Vec::with_capacity(parts.len());
        for part in parts {
            let next = u32::try_from(known.len()).unwrap_or(u32::MAX);
            numbers.push(*known.entry(&text[part.clone()]).or_insert(next));
        }
        numbers
    };
    let (old_names, new_names) = (numbered(before, &old), numbered(after, &new));
    let places = kept(&old_names, &new_names).unwrap_or_default();
    let pairs = places.into_iter().enumerate();
    let pairs = pairs.filter_map(|(was, at)| Some((old[was].clone(), new[at?].clone())));
    pairs.collect()
}

/// The lines something is written in, without where they end.
fn written_lines(text: &str) -> Vec<Range<usize>> {
    let mut begins = 0;
    let mut lines = Vec::new();
    for line in text.split_inclusive('\n') {
        if !line.trim().is_empty() {
            lines.push(begins..begins + line.trim_end_matches('\n').len());
        }
        begins += line.len();
    }
    lines
}

/// The words of a text, and each mark for something that was taken out as one. What stands
/// between them is none: two texts that have their spaces in common have nothing in common.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        let rest = &text[at..];
        let mark = TAKEN_OUT.iter().any(|begin| rest.starts_with(begin));
        let end = match mark.then(|| rest.find(']')).flatten() {
            Some(end) => end + 1,
            None if ch.is_alphanumeric() => {
                let end = rest.find(|ch: char| !ch.is_alphanumeric());
                end.unwrap_or(rest.len())
            }
            None => {
                at += ch.len_utf8();
                continue;
            }
        };
        words.push(at..at + end);
        at += end;
    }
    words
}

/// Every line that says the same has the same number: numbers are what is compared.
#[derive(Default)]
struct Names<'a>(HashMap<&'a str, u32>);

impl<'a> Names<'a> {
    fn known(&mut self, text: &'a str) -> Lines<'a> {
        let (mut starts, mut names) = (Vec::new(), Vec::new());
        let mut at = 0;
        for part in text.split_inclusive('\n') {
            starts.push(at);
            at += part.len();
            let new = u32::try_from(self.0.len()).unwrap_or(u32::MAX);
            names.push(*self.0.entry(part).or_insert(new));
        }
        starts.push(at);
        Lines {
            text,
            starts,
            names,
        }
    }
}

/// A text in its lines.
struct Lines<'a> {
    text: &'a str,
    /// Where each begins, and where the text ends.
    starts: Vec<usize>,
    names: Vec<u32>,
}

impl<'a> Lines<'a> {
    fn span(&self, from: usize, to: usize) -> &'a str {
        &self.text[self.starts[from]..self.starts[to]]
    }
}

/// Where each part of `before` stands in `after`, for those that were kept: the longest such
/// list there is. `None` where the two have too little in common to be told apart in time.
pub(crate) fn kept(before: &[u32], after: &[u32]) -> Option<Vec<Option<usize>>> {
    let mut places = vec![None; before.len()];
    let begin = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let end = (before[begin..].iter().rev())
        .zip(after[begin..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    for (at, place) in places.iter_mut().enumerate().take(begin) {
        *place = Some(at);
    }
    for back in 1..=end {
        places[before.len() - back] = Some(after.len() - back);
    }
    let old = &before[begin..before.len() - end];
    let new = &after[begin..after.len() - end];
    for (in_old, in_new) in in_common(old, new)? {
        places[begin + in_old] = Some(begin + in_new);
    }
    Some(places)
}

/// The pairs of places that hold the same in both, in order, as many as there can be: the
/// shortest way from one to the other through what has to be taken out and put in (Myers' greedy
/// algorithm). After `steps` such changes, `reached[k]` is how far into `old` the best way comes
/// that took out `k` more than it put in.
fn in_common(old: &[u32], new: &[u32]) -> Option<Vec<(usize, usize)>> {
    if old.is_empty() || new.is_empty() {
        return Some(Vec::new());
    }
    let most = (old.len() + new.len()).min(APART_MOST);
    // `k` may be negative: it is counted from the middle.
    let middle = most + 1;
    let mut reached = vec![0_usize; 2 * middle + 1];
    let mut ways: Vec<Vec<usize>> = Vec::new();
    for steps in 0..=most {
        ways.push(reached[middle - steps..=middle + steps].to_vec());
        for at in (middle - steps..=middle + steps).step_by(2) {
            let puts_in =
                at == middle - steps || (at != middle + steps && reached[at - 1] < reached[at + 1]);
            let mut x = if puts_in {
                reached[at + 1]
            } else {
                reached[at - 1] + 1
            };
            // As many were taken from `new` as `k` says.
            let Some(mut y) = (x + middle).checked_sub(at) else {
                continue;
            };
            while x < old.len() && y < new.len() && old[x] == new[y] {
                (x, y) = (x + 1, y + 1);
            }
            reached[at] = x;
            if x >= old.len() && y >= new.len() {
                return Some(way_back(old.len(), new.len(), &ways, middle));
            }
        }
    }
    None
}

/// Goes the way that was found back, and tells the places it kept.
fn way_back(mut x: usize, mut y: usize, ways: &[Vec<usize>], middle: usize) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (steps, reached) in ways.iter().enumerate().rev() {
        let of = |at: usize| reached[at + steps - middle];
        let at = x + middle - y;
        let (before_x, before_y) = if steps == 0 {
            (0, 0)
        } else {
            let puts_in = at == middle - steps || (at != middle + steps && of(at - 1) < of(at + 1));
            let from = if puts_in { at + 1 } else { at - 1 };
            let before = of(from);
            (before, before + middle - from)
        };
        while x > before_x && y > before_y {
            (x, y) = (x - 1, y - 1);
            pairs.push((x, y));
        }
        (x, y) = (before_x, before_y);
    }
    pairs.reverse();
    pairs
}
