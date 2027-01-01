//! A text as its words and its lines, and the parts it is taken into.

use std::collections::HashMap;
use std::ops::Range;

use serde_json::Value;

use super::MARK;

/// A word, or a mark as one.
#[derive(Debug, Clone)]
pub(super) struct Word {
    /// The same for the same word.
    pub(super) name: u32,
    pub(super) is_mark: bool,
    pub(super) at: Range<usize>,
}

#[derive(Default)]
pub(super) struct Names(HashMap<String, u32>);

impl Names {
    fn name(&mut self, word: &str) -> u32 {
        let next = u32::try_from(self.0.len()).unwrap_or(u32::MAX);
        *self.0.entry(word.to_lowercase()).or_insert(next)
    }

    /// The words of a text, and each mark in it as one.
    fn words(&mut self, text: &str) -> Vec<Word> {
        let marks = MARK.as_ref().into_iter().flat_map(|it| it.find_iter(text));
        let ends = text.len()..text.len();
        let (mut words, mut at) = (Vec::new(), 0);
        for mark in marks.map(|it| it.range()).chain([ends]) {
            let between = &text[at..mark.start];
            for part in between.split_inclusive(|ch: char| !ch.is_alphanumeric()) {
                let word = part.trim_end_matches(|ch: char| !ch.is_alphanumeric());
                if !word.is_empty() {
                    words.push(Word {
                        name: self.name(word),
                        is_mark: false,
                        at: at..at + word.len(),
                    });
                }
                at += part.len();
            }
            if !mark.is_empty() {
                words.push(Word {
                    name: self.name(&text[mark.clone()]),
                    is_mark: true,
                    at: mark.clone(),
                });
            }
            at = mark.end;
        }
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

/// The words of a part, without its marks.
pub(super) fn spoken(part: &[Word]) -> usize {
    part.iter().filter(|word| !word.is_mark).count()
}

pub(super) fn is_marked(part: &[Word]) -> bool {
    part.iter().any(|word| word.is_mark)
}

/// How often each word stands in a part, and whether it is a mark.
pub(super) fn counted(part: &[Word]) -> HashMap<u32, (usize, bool)> {
    let mut counted: HashMap<u32, (usize, bool)> = HashMap::new();
    for word in part {
        counted.entry(word.name).or_insert((0, word.is_mark)).0 += 1;
    }
    counted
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
    /// It is the first one, or a line without words stands before it.
    begins: bool,
    /// The same stood in another line as well. What was written twice only now is a copy.
    pub(super) repeats: bool,
    is_marked: bool,
    is_heading: bool,
}

impl Text {
    pub(super) fn read(text: &str, names: &mut Names) -> Self {
        let words = names.words(text);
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
            lines.push(Line {
                is_marked: is_marked(here),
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

    /// The words of each of these parts, which are lines that follow each other.
    pub(super) fn said(&self, parts: &[Range<usize>]) -> Vec<&[Word]> {
        let words = |part: &Range<usize>| {
            self.lines[part.start].words.start..self.lines[part.end - 1].words.end
        };
        parts.iter().map(|part| &self.words[words(part)]).collect()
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
        let word = words.get(at?).filter(|word| !word.is_mark);
        word.map(|word| word.name)
    })
}
