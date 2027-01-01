//! Which part of what others made of an artifact was which part of its owner's, and so what each
//! mark in it stands for.
//!
//! All marks of a kind look alike, so it tells nothing that one stands where another stood:
//! somebody may have sorted a list, or taken out one line and written on in the next. Each part is
//! known again by its words, wherever it went: a paragraph first, then the lines in it, and then
//! the place of a mark between the words of its line. A line that stands under every name does not
//! say whose it is. It is known by where it stands, between two that do.
//!
//! What could be either of two is neither. Its mark stays, and the owner hears that something of
//! theirs gave way. That somebody else's address stands in its place would be told to nobody.

mod around;
mod parts;
mod text;

use std::collections::{HashMap, HashSet};
use std::iter;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use parts::{Change, Part, Parts};
use text::{
    Apart, Names, Text, Word, beside, counted, find_what_repeats, looks, once_in_both,
    stands_around,
};

/// What stands where something was taken out.
pub(super) static MARK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:Bearer )?\[REDACTED:[A-Z_]+\]").ok());

/// Which entry of a list each entry was, after somebody else changed the list. `taken_out`: what
/// stood at the marks of each, if that is one's, as in a list of people.
pub(super) fn entries(
    before: &[Value],
    after: &[Value],
    taken_out: &[Vec<&str>],
) -> Vec<Option<usize>> {
    let mut names = Names::default();
    let mut read = |list: &[Value]| -> Vec<(Vec<Word>, u64)> {
        let each = list.iter();
        each.map(|entry| (names.words_in(entry), looks(&entry.to_string())))
            .collect()
    };
    let (old, new) = (read(before), read(after));
    let whose = taken_out
        .iter()
        .map(|it| it.iter().map(|it| names.taken_out(it)).collect());
    let whose: Vec<Vec<u32>> = whose.collect();
    let whose = whose.into_iter().chain(iter::repeat_with(Vec::new));
    let old = old.iter().zip(whose).map(|((words, looks), whose)| Part {
        words,
        looks: *looks,
        whose,
    });
    let new = new.iter().map(|(words, looks)| Part {
        words,
        looks: *looks,
        whose: Vec::new(),
    });
    let mut parts = Parts::read(old.collect(), new.collect(), &names, |_| true);
    parts.know_again();
    parts.from
}

/// Two texts, and which line of the one each line of the other was.
struct Lines<'a> {
    old: &'a Text,
    new: &'a Text,
    names: &'a Names,
    each: Parts<'a>,
}

impl<'a> Lines<'a> {
    fn read(old: &'a Text, new: &'a Text, names: &'a Names) -> Self {
        let each = |text: &'a Text| {
            let lines = (0..text.lines.len()).map(|at| (at..at + 1, &text.lines[at].whose));
            lines
                .map(|(at, whose)| text.part(&at, whose.clone()))
                .collect()
        };
        let each = Parts::read(each(old), each(new), names, |_| true);
        let mut lines = Self {
            old,
            new,
            names,
            each,
        };
        // What can be told of the whole text comes first: in a part of it a line may look like
        // another only because its own went elsewhere.
        lines.each.know_again();
        lines.look(0..old.lines.len(), 0..new.lines.len(), Apart::Sections);
        lines.each.know_again();
        lines
    }

    /// Looks at each part by itself: what stands in several is known there by the others.
    fn look(&mut self, old: Range<usize>, new: Range<usize>, apart: Apart) {
        if matches!(apart, Apart::Lines) {
            return self.each.in_their_places(old, new);
        }
        let [was, is] = apart.parts((self.old, &old), (self.new, &new));
        if let ([was], [is]) = (was.as_slice(), is.as_slice()) {
            return self.look(was.clone(), is.clone(), apart.next());
        }
        let tells = |at: usize| {
            let mut lines = self.old.lines[was[at].clone()].iter();
            lines.any(|line| !line.repeats)
        };
        let old = was.iter().map(|it| self.old.part(it, self.whose(it)));
        let new = is.iter().map(|it| self.new.part(it, Vec::new()));
        let mut parts = Parts::read(old.collect(), new.collect(), self.names, tells);
        parts.know_again();
        for (part, known) in is.into_iter().zip(parts.from) {
            if let Some(known) = known {
                self.look(was[known].clone(), part, apart.next());
            }
        }
    }

    /// What was taken out of this part, if it is what stands under one name: each of its lines
    /// with a mark stands under others as well, and none stands here twice.
    fn whose(&self, part: &Range<usize>) -> Vec<u32> {
        let marked = part.clone().filter(|at| self.old.lines[*at].is_marked);
        let (mut marked, mut seen) = (marked, HashSet::new());
        if marked.all(|at| self.old.lines[at].repeats && seen.insert(self.each.said[at])) {
            let lines = self.old.lines[part.clone()].iter();
            lines.flat_map(|line| line.whose.iter().copied()).collect()
        } else {
            Vec::new()
        }
    }

    /// Whether this mark of a line that was changed came with the words of another one, which
    /// stands as it did: what was copied there has the mark that it had.
    fn is_of_a_copy(&self, (was, mark): (usize, usize), (at, now): (usize, usize)) -> bool {
        let (own, new) = (self.old.line(was), self.new.line(at));
        let is_copied = |says: usize| {
            let other = &self.each.all[says];
            let line = self.old.line(other.places[0]);
            let mut marks = (0..line.len()).filter(|at| line[*at].is_mark);
            other.now > 0
                && marks.any(|it| {
                    stands_around(line, it, new, now) && !stands_around(line, it, own, mark)
                })
        };
        !stands_around(own, mark, new, now) && self.each.made_of(at).any(is_copied)
    }
}

// ---- the marks of a text ------------------------------------------------------------------------

/// Where a mark stood in one text, and where it stands in the other.
pub(super) type Pair = (Range<usize>, Range<usize>);

/// The marks of `before` that still stand in `after`, in the order they have there. `taken_out`:
/// what stood at each of them.
pub(super) fn still_there(before: &str, after: &str, taken_out: &[&str]) -> Vec<Pair> {
    let mut names = Names::of(before, after);
    let mut old = Text::read(before, taken_out, &mut names);
    let mut new = Text::read(after, &[], &mut names);
    find_what_repeats(&mut old, &mut new);
    let lines = Lines::read(&old, &new, &names);
    let mut found = Found::default();
    for (at, was) in lines.each.from.iter().enumerate() {
        if let Some(was) = was.filter(|was| !lines.is_beside_another(*was, at)) {
            let pairs = between(old.line(was), new.line(at), false).into_iter();
            for (mark, now) in
                pairs.filter(|(mark, now)| !lines.is_of_a_copy((was, *mark), (at, *now)))
            {
                found.add(&old.line(was)[mark], &new.line(at)[now]);
            }
        }
    }
    found.rest(&lines);
    found.pairs.sort_by_key(|(_, at)| at.start);
    found.pairs
}

/// Whether a mark that stands here now can be another than the one that stood here: something went
/// and something came, or there are several and something was copied.
fn is_rewritten(old: &[Word], new: &[Word], several: bool) -> bool {
    let (was, is) = (counted(old), counted(new));
    let times = |words: &HashMap<u32, (usize, &Word)>, word: &Word| {
        words.get(&word.name).map_or(0, |(times, _)| *times)
    };
    let counts = |(_, word): &(usize, &Word)| !word.is_number;
    let more = |(_, word): &(usize, &Word)| times(&is, word) > times(&was, word);
    let less = |(_, word): &(usize, &Word)| times(&is, word) < times(&was, word);
    let went = was.values().filter(|it| counts(it)).any(less);
    (several && was.values().filter(|it| counts(it)).any(more))
        || (went && is.values().filter(|it| counts(it)).any(more))
}

/// The marks that stand between the same two words as they did, as many of a kind as there were.
/// `all`: only if that is so for every mark there is, no word stands on another side of another,
/// and nobody else can have come to stand beside one of them.
fn between(old: &[Word], new: &[Word], all: bool) -> Vec<(usize, usize)> {
    let in_both = once_in_both(old, new).into_iter();
    let in_both = in_both.filter(|(_, at)| new[*at].is_said());
    let mut pairs = Vec::new();
    let (mut first, mut first_new) = (0, 0);
    for (end, end_new) in in_both.chain([(old.len(), new.len())]) {
        let mut both: HashMap<u32, [Vec<usize>; 2]> = HashMap::new();
        for (nth, words, places) in [(0, old, first..end), (1, new, first_new..end_new)] {
            for at in places.filter(|at| words[*at].is_mark) {
                both.entry(words[at].name).or_default()[nth].push(at);
            }
        }
        let is_told = || {
            let is_even = both.values().all(|[old, new]| old.len() == new.len());
            let several = both.values().any(|[old, _]| old.len() > 1);
            let is_other = || is_rewritten(&old[first..end], &new[first_new..end_new], several);
            first <= end && is_even && (both.is_empty() || !is_other())
        };
        if all && !is_told() {
            return Vec::new();
        }
        for [old, new] in both
            .into_values()
            .filter(|[old, new]| old.len() == new.len())
        {
            pairs.extend(old.into_iter().zip(new));
        }
        (first, first_new) = (end + 1, end_new + 1);
    }
    pairs
}

#[derive(Default)]
struct Found {
    pairs: Vec<Pair>,
    /// Where those marks begin, in both texts.
    was: HashSet<usize>,
    is: HashSet<usize>,
}

impl Found {
    fn add(&mut self, was: &Word, is: &Word) {
        if !self.was.contains(&was.at.start) && !self.is.contains(&is.at.start) {
            self.was.insert(was.at.start);
            self.is.insert(is.at.start);
            self.pairs.push((was.at.clone(), is.at.clone()));
        }
    }

    /// Lines that somebody put together or took apart: what stands between two lines that are as
    /// they were goes by its words alone. Most of those that stand nowhere else have to be there
    /// still, no line with marks may be there twice, every mark has to be one that can be told,
    /// each has to stand beside a word it stood beside, and nobody else may have come there.
    fn rest(&mut self, lines: &Lines<'_>) {
        let (old, new, from) = (lines.old, lines.new, &lines.each.from);
        let has_all = |words: &[Word], found: &HashSet<usize>| {
            let mut marks = words.iter().filter(|word| word.is_mark);
            marks.all(|mark| found.contains(&mark.at.start))
        };
        let Some(near) = &lines.each.near else {
            return;
        };
        if has_all(&old.words, &self.was) || has_all(&new.words, &self.is) {
            return;
        }
        let same = |(at, was): (usize, &Option<usize>)| {
            was.filter(|was| old.says(*was) == new.says(at) && has_all(new.line(at), &self.is))
        };
        let same: Vec<Option<usize>> = from.iter().enumerate().map(same).collect();
        let elsewhere: HashSet<usize> = same.iter().flatten().copied().collect();
        let in_all = counted(&old.words);
        let (mut begins, mut first) = (0, 0);
        for end in 0..=new.lines.len() {
            let until = match same.get(end) {
                Some(None) => continue,
                Some(Some(was)) => *was,
                None => old.lines.len(),
            };
            let is_one = |was: &usize| (first..until).contains(was) && !elsewhere.contains(was);
            let mut seen = HashSet::new();
            let is_here = |at: usize| {
                let near = near[at].iter().map(|(says, _)| &lines.each.all[*says]);
                let mut near = near.filter(|it| it.is_marked).map(|it| &it.places);
                from[at].iter().all(is_one)
                    && near.all(|places| places.iter().all(is_one) && seen.insert(places[0]))
            };
            if (begins..end).all(is_here) {
                let was = (first..until).filter(is_one).flat_map(|at| old.line(at));
                let is = (begins..end).flat_map(|at| new.line(at));
                let (was, is): (Vec<Word>, Vec<Word>) =
                    (was.cloned().collect(), is.cloned().collect());
                let there = counted(&is);
                let tells = |word: &&Word| word.is_said() && in_all[&word.name].0 == 1;
                let (stays, gone): (Vec<&Word>, Vec<&Word>) =
                    (was.iter().filter(tells)).partition(|word| there.contains_key(&word.name));
                let pairs = between(&was, &is, true);
                let is_right = |(mark, now): &(usize, usize)| {
                    let (was, is_now) = (old.beside[&was[*mark].at.start], beside(&is, *now));
                    let same = |side: usize| was[side].is_some() && was[side] == is_now[side];
                    self.is.contains(&is[*now].at.start) || same(0) || same(1)
                };
                let whose = (first..until).filter(is_one);
                let whose = whose.flat_map(|at| old.lines[at].whose.iter().copied());
                let whose: Vec<u32> = whose.collect();
                let (each, is_said) = (&lines.each, parts::said(&is));
                let in_all = parts::changed(&was, &is);
                // Whoever stood in the line of a mark is gone, and who stands in it now may have
                // stood in the line before. Or somebody was put in there who stands elsewhere too.
                let is_anothers = |(mark, now): &(usize, usize)| {
                    let before = old.line_at(was[*mark].at.start);
                    let after = new.line_at(is[*now].at.start);
                    let whose = &old.lines[before].whose;
                    let change = Change::new(old.line(before), new.line(after), &is_said);
                    let put_in = &in_all.among & &parts::said(new.line(after));
                    lines.is_beside_another(before, after)
                        || each.names_another(whose, &put_in)
                        || (!parts::said(old.line(before)).is_subset(&is_said)
                            && each.is_anothers(whose, &change))
                };
                let is_told = stays.len() > gone.len()
                    && pairs.iter().all(is_right)
                    && !each.is_anothers(&whose, &in_all);
                let told = pairs.into_iter().filter(|_| is_told);
                for (mark, now) in told.filter(|pair| !is_anothers(pair)) {
                    self.add(&was[mark], &is[now]);
                }
            }
            (begins, first) = (end + 1, until + 1);
        }
    }
}

#[cfg(test)]
#[path = "marks_tests.rs"]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
