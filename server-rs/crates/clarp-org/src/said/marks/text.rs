//! A text as its words and its lines, and the parts it is taken into.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::iter;
use std::ops::Range;

use serde_json::Value;

use super::MARK;
use super::parts::Part;

/// The marks of what somebody is reached by.
const REACHES: [&str; 2] = ["EMAIL", "PHONE"];

/// A word, or a mark as one.
#[derive(Debug, Clone)]
pub(super) struct Word {
    /// The same for the same word.
    pub(super) name: u32,
    pub(super) is_mark: bool,
    /// It is the number that an entry of a list has. Whoever takes one out gives the rest others.
    pub(super) is_number: bool,
    pub(super) at: Range<usize>,
}

impl Word {
    /// Whether it is a word that somebody wrote, and stands where they wrote it.
    pub(super) fn is_said(&self) -> bool {
        !self.is_mark && !self.is_number
    }
}

#[derive(Default)]
pub(super) struct Names {
    all: HashMap<String, u32>,
    /// The addresses that have a word in them, as most have the name of whoever is reached there.
    addresses: HashMap<u32, Vec<u32>>,
    /// The number of a line says whose it is, where nothing else in it does.
    pub(super) numbers_tell: bool,
}

impl Names {
    /// For a text and what it became. Who takes an entry out of a list gives the rest other
    /// numbers. Where there are as many marks as there were, and the same numbers, nobody did.
    pub(super) fn of(before: &str, after: &str) -> Self {
        let mut names = Self {
            numbers_tell: true,
            ..Self::default()
        };
        let [was, is] = [before, after].map(|text| {
            let words = names.words(text).into_iter();
            let words = words.filter(|word| word.is_number || word.is_mark);
            let mut words: Vec<u32> = words.map(|word| word.name).collect();
            words.sort_unstable();
            words
        });
        names.numbers_tell = was == is;
        names
    }

    fn name(&mut self, word: &str) -> u32 {
        let next = u32::try_from(self.all.len()).unwrap_or(u32::MAX);
        *self.all.entry(word.to_lowercase()).or_insert(next)
    }

    /// What was taken out somewhere.
    pub(super) fn taken_out(&mut self, text: &str) -> u32 {
        let name = self.name(text);
        let reached = text.split_once('@').map_or("", |(reached, _)| reached);
        for word in self.words(reached) {
            let addresses = self.addresses.entry(word.name).or_default();
            if !addresses.contains(&name) {
                addresses.push(name);
            }
        }
        name
    }

    /// The addresses that were taken out and have this word in them.
    pub(super) fn addresses(&self, word: u32) -> &[u32] {
        self.addresses.get(&word).map_or(&[], Vec::as_slice)
    }

    pub(super) fn is_in_any(&self, word: u32) -> bool {
        self.addresses.contains_key(&word)
    }

    /// Whether one of these addresses has it.
    pub(super) fn is_in(&self, word: u32, addresses: &[u32]) -> bool {
        self.addresses(word).iter().any(|it| addresses.contains(it))
    }

    /// The words of a text, and each mark in it as one.
    fn words(&mut self, text: &str) -> Vec<Word> {
        let marks = MARK.as_ref().into_iter().flat_map(|it| it.find_iter(text));
        let ends = text.len()..text.len();
        let (mut words, mut at) = (Vec::new(), 0);
        for mark in marks.map(|it| it.range()).chain([ends]) {
            let begins = at;
            for end in ends_of_words(&text[begins..mark.start]) {
                let (part, end) = (&text[at..begins + end], begins + end);
                let word = part.trim_end_matches(|ch: char| !ch.is_alphanumeric());
                if !word.is_empty() {
                    let here = at..at + word.len();
                    let is_number = is_number_of_entry(text, &here);
                    // With its dot, so that it is no number that stands in a text.
                    let says = &text[at..here.end + usize::from(is_number)];
                    words.push(Word {
                        name: self.name(says),
                        is_mark: false,
                        is_number,
                        at: here,
                    });
                }
                at = end;
            }
            if !mark.is_empty() {
                words.push(Word {
                    name: self.name(&text[mark.clone()]),
                    is_mark: true,
                    is_number: false,
                    at: mark.clone(),
                });
            }
            at = mark.end;
        }
        if self.numbers_tell {
            return words;
        }
        // With nothing else in its line such a number says of nobody whose line it is.
        let is_alone = |at: usize| {
            let next = words[at + 1..].iter().find(|word| !word.is_mark);
            words[at].is_number
                && next.is_none_or(|next| text[words[at].at.end..next.at.start].contains('\n'))
        };
        let mut alone = (0..words.len())
            .map(is_alone)
            .collect::<Vec<_>>()
            .into_iter();
        words.retain(|_| !alone.next().unwrap_or_default());
        words
    }

    /// The words anywhere in this, without what its fields are called.
    pub(super) fn words_in(&mut self, value: &Value) -> Vec<Word> {
        match value {
            Value::Null => Vec::new(),
            Value::String(text) => self.words(text),
            Value::Bool(_) | Value::Number(_) => self.words(&value.to_string()),
            Value::Array(several) => several.iter().flat_map(|it| self.words_in(it)).collect(),
            Value::Object(fields) => fields.values().flat_map(|it| self.words_in(it)).collect(),
        }
    }
}

/// Where each word of a text ends, with the sign behind it. A number is one word with what stands in
/// it, as in `1.0.5`: a `0` of its own tells nothing of that.
fn ends_of_words(text: &str) -> impl Iterator<Item = usize> {
    let is_digit = |at: Option<usize>| {
        let sign = at.and_then(|at| text.as_bytes().get(at));
        sign.is_some_and(u8::is_ascii_digit)
    };
    let signs = text.match_indices(|ch: char| !ch.is_alphanumeric());
    let signs = signs.filter(move |(at, sign)| {
        let is_in_number =
            matches!(*sign, "." | ",") && is_digit(at.checked_sub(1)) && is_digit(Some(at + 1));
        !is_in_number
    });
    let ends = signs.map(|(at, sign)| at + sign.len());
    ends.chain([text.len()])
}

/// Whether this word is the number of an entry, as in `2. Ann`.
fn is_number_of_entry(text: &str, word: &Range<usize>) -> bool {
    let ends = text[word.end..].strip_prefix(['.', ')']);
    let mut before = text[..word.start].chars().rev();
    text[word.clone()].bytes().all(|ch| ch.is_ascii_digit())
        && ends.is_some_and(|rest| rest.chars().next().is_none_or(char::is_whitespace))
        && before
            .find(|ch| *ch == '\n' || ch.is_alphanumeric())
            .is_none_or(|ch| ch == '\n')
}

/// A line without the number that it has as an entry.
fn unnumbered(line: &str) -> &str {
    let from = line.find(char::is_alphanumeric).unwrap_or(0);
    let digits = line[from..].bytes().take_while(u8::is_ascii_digit);
    let number = from..from + digits.count();
    match !number.is_empty() && is_number_of_entry(line, &number) {
        true => &line[number.end..],
        false => line,
    }
}

/// The same for two that look the same, but for their spaces. Signs may be all that tells one
/// from another, as `C` from `C++`.
pub(super) fn looks(text: &str) -> u64 {
    let mut looks = DefaultHasher::new();
    let signs = text.chars().filter(|ch| !ch.is_whitespace());
    signs.for_each(|ch| ch.hash(&mut looks));
    looks.finish()
}

/// The words of a part, without its marks.
pub(super) fn spoken(part: &[Word]) -> usize {
    part.iter().filter(|word| !word.is_mark).count()
}

pub(super) fn is_marked(part: &[Word]) -> bool {
    part.iter().any(|word| word.is_mark)
}

/// How often each word stands in a part, and one of them.
pub(super) fn counted(part: &[Word]) -> HashMap<u32, (usize, &Word)> {
    let mut counted: HashMap<u32, (usize, &Word)> = HashMap::new();
    for word in part {
        counted.entry(word.name).or_insert((0, word)).0 += 1;
    }
    counted
}

/// Where each word stands that stands once in both, in the order of the new one.
pub(super) fn once_in_both(old: &[Word], new: &[Word]) -> Vec<(usize, usize)> {
    let once = |words: &[Word]| {
        let mut once: HashMap<u32, Option<usize>> = HashMap::new();
        for (at, word) in words.iter().enumerate() {
            let place = once.entry(word.name).or_insert(Some(at));
            *place = place.filter(|first| *first == at);
        }
        once
    };
    let (was, is) = (once(old), once(new));
    let place = |words: &HashMap<u32, Option<usize>>, name| words.get(&name).copied().flatten();
    let both = new.iter().enumerate().filter_map(|(at, word)| {
        place(&is, word.name)?;
        Some((place(&was, word.name)?, at))
    });
    both.collect()
}

/// As many of those as stand in the same order in both.
pub(super) fn in_order(old: &[Word], new: &[Word]) -> Vec<(usize, usize)> {
    let both = once_in_both(old, new);
    // Of the rows of each length the one that ends first, as the place of its last in `both`.
    let (mut rows, mut before): (Vec<usize>, Vec<Option<usize>>) = (Vec::new(), Vec::new());
    for (nth, (was, _)) in both.iter().enumerate() {
        let shorter = rows.partition_point(|last| both[*last].0 < *was);
        before.push(shorter.checked_sub(1).map(|row| rows[row]));
        match rows.get_mut(shorter) {
            Some(last) => *last = nth,
            None => rows.push(nth),
        }
    }
    let row = iter::successors(rows.last().copied(), |nth| before[*nth]);
    let mut row: Vec<(usize, usize)> = row.map(|nth| both[nth]).collect();
    row.reverse();
    row
}

/// Whether all of a line stands around this mark of another one as it does around its own.
pub(super) fn stands_around(line: &[Word], mark: usize, other: &[Word], at: usize) -> bool {
    let from = at.checked_sub(mark);
    let here = from.and_then(|from| other.get(from..from + line.len()));
    here.is_some_and(|here| here.iter().zip(line).all(|(one, two)| one.name == two.name))
}

pub(super) struct Text {
    pub(super) words: Vec<Word>,
    pub(super) lines: Vec<Line>,
    /// What stands beside each mark in its line, by where the mark begins.
    pub(super) beside: HashMap<usize, Beside>,
}

/// A line that has words.
pub(super) struct Line {
    words: Range<usize>,
    looks: u64,
    /// What was taken out of it, as names of it.
    pub(super) whose: Vec<u32>,
    /// It is the first one, or a line without words stands before it.
    begins: bool,
    /// The same stood in another line as well. What was written twice only now is a copy.
    pub(super) repeats: bool,
    pub(super) is_marked: bool,
    /// Somebody is reached by what was taken out of it: an address of theirs, or their number.
    pub(super) reaches: bool,
    is_heading: bool,
}

/// Where something stands beside a line.
#[derive(Debug, Clone, Copy)]
pub(super) enum Side {
    Over,
    Under,
}

/// A line that stands near another one, or a part of it.
#[derive(Clone)]
pub(super) struct Near {
    pub(super) line: usize,
    pub(super) words: Range<usize>,
    pub(super) is_whole: bool,
}

impl Text {
    /// `taken_out`: what stood at each of its marks, where that is known.
    pub(super) fn read(text: &str, taken_out: &[&str], names: &mut Names) -> Self {
        let words = names.words(text);
        let mut taken_out = taken_out.iter();
        let (mut lines, mut next_to) = (Vec::new(), HashMap::new());
        let (mut ends, mut next, mut begins) = (0, 0, true);
        for line in text.split_inclusive('\n') {
            ends += line.len();
            let first = next;
            next += words[next..].partition_point(|word| word.at.start < ends);
            if first == next {
                begins = true;
                continue;
            }
            let here = &words[first..next];
            let marks = (0..here.len()).filter(|at| here[*at].is_mark);
            next_to.extend(marks.map(|at| (here[at].at.start, beside(here, at))));
            let marks = here.iter().filter(|word| word.is_mark);
            let reaches = |mark: &Word| REACHES.iter().any(|it| text[mark.at.clone()].contains(it));
            let (marks, reaches) = (marks.clone().count(), marks.clone().any(reaches));
            let taken_out = taken_out.by_ref().take(marks);
            lines.push(Line {
                looks: looks(match names.numbers_tell {
                    true => line,
                    false => unnumbered(line),
                }),
                whose: taken_out.map(|it| names.taken_out(it)).collect(),
                is_marked: marks > 0,
                reaches,
                is_heading: is_heading(line),
                words: first..next,
                begins,
                repeats: false,
            });
            begins = false;
        }
        Self {
            words,
            lines,
            beside: next_to,
        }
    }

    pub(super) fn line(&self, at: usize) -> &[Word] {
        &self.words[self.lines[at].words.clone()]
    }

    /// Lines that follow each other, as one part. `whose`: what was taken out of it.
    pub(super) fn part(&self, lines: &Range<usize>, whose: Vec<u32>) -> Part<'_> {
        let lines = &self.lines[lines.clone()];
        let first = lines.first().map_or(0, |line| line.words.start);
        let last = lines.last().map_or(first, |line| line.words.end);
        let mut looks = DefaultHasher::new();
        lines.iter().for_each(|line| line.looks.hash(&mut looks));
        Part {
            words: &self.words[first..last],
            looks: looks.finish(),
            whose,
        }
    }

    /// The line that has this place of the text.
    pub(super) fn line_at(&self, place: usize) -> usize {
        let begins = |line: &Line| self.words[line.words.start].at.start;
        let until = self.lines.partition_point(|line| begins(line) <= place);
        until.saturating_sub(1)
    }

    /// The line right over this one or right under it, if none without words stands between them.
    pub(super) fn next_to(&self, at: usize, side: Side) -> Option<usize> {
        let (next, lower) = match side {
            Side::Over => (at.checked_sub(1)?, at),
            Side::Under => (at + 1, at + 1),
        };
        self.lines.get(lower).filter(|it| !it.begins).map(|_| next)
    }

    /// What stands right over this line or right under it, the nearest first: the lines up to the
    /// next one that has a mark, and as much of that one as stands on this side of its mark. One
    /// that `is_passed` does not end it.
    pub(super) fn beside_line(
        &self,
        at: usize,
        side: Side,
        is_passed: impl Fn(usize) -> bool,
    ) -> Vec<Near> {
        let mut near = Vec::new();
        let first = self.next_to(at, side);
        for line in iter::successors(first, |at| self.next_to(*at, side)) {
            let mut words = self.lines[line].words.clone();
            let is_whole = !self.lines[line].is_marked;
            if !is_whole {
                let mut marks = words.clone().filter(|word| self.words[*word].is_mark);
                match side {
                    Side::Over => {
                        words.start = marks.next_back().map_or(words.end, |mark| mark + 1);
                    }
                    Side::Under => words.end = marks.next().unwrap_or(words.start),
                }
            }
            near.push(Near {
                line,
                words,
                is_whole,
            });
            if !is_whole && !is_passed(line) {
                break;
            }
        }
        near
    }

    /// The heading that this line stands under.
    pub(super) fn heading(&self, at: usize) -> Option<Near> {
        let line = (0..at).rev().find(|line| self.lines[*line].is_heading)?;
        Some(Near {
            line,
            words: self.lines[line].words.clone(),
            is_whole: true,
        })
    }

    pub(super) fn says(&self, at: usize) -> Vec<u32> {
        self.line(at).iter().map(|word| word.name).collect()
    }
}

/// A heading of a text, or of a page.
fn is_heading(line: &str) -> bool {
    let line = line.trim_start();
    let level = line.strip_prefix("<h").and_then(|rest| rest.chars().next());
    line.starts_with('#') || level.is_some_and(|level| level.is_ascii_digit())
}

pub(super) fn find_what_repeats(old: &mut Text, new: &mut Text) {
    let mut times: HashMap<Vec<u32>, (usize, usize)> = HashMap::new();
    for at in 0..old.lines.len() {
        times.entry(old.says(at)).or_default().0 += 1;
    }
    for at in 0..new.lines.len() {
        times.entry(new.says(at)).or_default().1 += 1;
    }
    for text in [old, new] {
        for at in 0..text.lines.len() {
            text.lines[at].repeats = match times.get(&text.says(at)) {
                Some((0, after)) => *after > 1,
                Some((before, _)) => *before > 1,
                None => false,
            };
        }
    }
}

/// The ways a text is taken apart, one after the other.
#[derive(Clone, Copy)]
pub(super) enum Apart {
    /// Into its headings, each with what stands under it.
    Sections,
    Paragraphs,
    /// Between the lines that stand around each entry of a list, as the tags of a page do.
    Entries,
    /// Into a name and what stands under it, or over it, as it does for every other name.
    Named,
    Lines,
}

impl Apart {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Sections => Self::Paragraphs,
            Self::Paragraphs => Self::Entries,
            Self::Entries => Self::Named,
            Self::Named | Self::Lines => Self::Lines,
        }
    }

    /// Both texts in parts, each in the same way. A part is lines that follow each other.
    pub(super) fn parts(
        self,
        old: (&Text, &Range<usize>),
        new: (&Text, &Range<usize>),
    ) -> [Vec<Range<usize>>; 2] {
        // Whether what stands under each name is the first thing here. `None`: it is not clear.
        let (text, lines) = old;
        let ends = text.lines[lines.clone()]
            .first()
            .zip(text.lines[lines.clone()].last());
        let sided = ends.filter(|(first, last)| first.repeats != last.repeats);
        let sided = sided.map(|(first, _)| first.repeats);
        [old, new].map(|(text, lines)| {
            let is = |at: usize| &text.lines[at];
            let is_tag = |at: usize| is(at).repeats && !is(at).is_marked;
            let begins = |at: usize| match self {
                Self::Sections => is(at).is_heading,
                Self::Paragraphs => is(at).begins,
                Self::Entries => is_tag(at) != is_tag(at - 1),
                Self::Named => {
                    sided.is_some_and(|side| is(at).repeats == side && is(at - 1).repeats != side)
                }
                Self::Lines => true,
            };
            let (mut parts, mut from) = (Vec::new(), lines.start);
            for at in lines
                .clone()
                .skip(1)
                .filter(|at| begins(*at))
                .chain([lines.end])
            {
                if from < at && !(matches!(self, Self::Entries) && is_tag(from)) {
                    parts.push(from..at);
                }
                from = at;
            }
            parts
        })
    }
}

/// The word before something and the word after it, where these are no marks.
pub(super) type Beside = [Option<u32>; 2];

pub(super) fn beside(words: &[Word], at: usize) -> Beside {
    [at.checked_sub(1), Some(at + 1)].map(|at| {
        let word = words.get(at?).filter(|word| word.is_said());
        word.map(|word| word.name)
    })
}
