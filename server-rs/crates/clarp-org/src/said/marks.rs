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

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// What stands where something was taken out.
pub(super) static MARK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:Bearer )?\[REDACTED:[A-Z_]+\]").ok());

/// So often it is looked up where a word stands, for the parts that were changed. In a text that
/// is very long and was changed throughout, those are not known again.
const STEPS_MOST: usize = 20_000_000;

/// A word, or a mark as one.
#[derive(Debug, Clone)]
struct Word {
    /// The same for the same word.
    name: u32,
    is_mark: bool,
    at: Range<usize>,
}

#[derive(Default)]
struct Names(HashMap<String, u32>);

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
    fn words_in(&mut self, value: &Value) -> Vec<Word> {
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
fn spoken(part: &[Word]) -> usize {
    part.iter().filter(|word| !word.is_mark).count()
}

fn is_marked(part: &[Word]) -> bool {
    part.iter().any(|word| word.is_mark)
}

/// How often each word stands in a part, and whether it is a mark.
fn counted(part: &[Word]) -> HashMap<u32, (usize, bool)> {
    let mut counted: HashMap<u32, (usize, bool)> = HashMap::new();
    for word in part {
        counted.entry(word.name).or_insert((0, word.is_mark)).0 += 1;
    }
    counted
}

// ---- parts that are known again ----------------------------------------------------------------

/// Which entry of a list each entry was, after somebody else changed the list.
pub(super) fn entries(before: &[Value], after: &[Value]) -> Vec<Option<usize>> {
    fn slices(entries: &[Vec<Word>]) -> Vec<&[Word]> {
        entries.iter().map(Vec::as_slice).collect()
    }
    let mut names = Names::default();
    let mut words = |list: &[Value]| -> Vec<Vec<Word>> {
        list.iter().map(|entry| names.words_in(entry)).collect()
    };
    let (old, new) = (words(before), words(after));
    let mut parts = Parts::read(slices(&old), slices(&new), |_| true);
    parts.know_again();
    parts.from
}

/// Something that is said in a part, or in several.
#[derive(Default)]
struct Saying {
    /// Which parts said it, and how many do now.
    places: Vec<usize>,
    now: usize,
    is_marked: bool,
    /// It can be known by what it says. What stands under every name cannot.
    tells: bool,
}

/// The parts of a text or the entries of a list, before and after somebody else changed it.
struct Parts<'a> {
    old: Vec<&'a [Word]>,
    new: Vec<&'a [Word]>,
    /// What each of them says, as the place of it in `all`.
    said: Vec<usize>,
    says: Vec<usize>,
    all: Vec<Saying>,
    /// What each of the new ones has the most of, and how many words are not the same: more than
    /// half of what tells it from the rest. A list says much the same of everybody, and only a
    /// name says of whom. `None`: there is too much to tell.
    near: Option<Vec<Vec<(usize, usize)>>>,
    /// Which part each of the new ones was, and of which of the old ones that is known.
    from: Vec<Option<usize>>,
    taken: Vec<bool>,
}

impl<'a> Parts<'a> {
    fn read(old: Vec<&'a [Word]>, new: Vec<&'a [Word]>, tells: impl Fn(usize) -> bool) -> Self {
        let mut numbers: HashMap<Vec<u32>, usize> = HashMap::new();
        let mut number = |part: &&[Word]| {
            let next = numbers.len();
            let says = part.iter().map(|word| word.name).collect();
            *numbers.entry(says).or_insert(next)
        };
        let said: Vec<usize> = old.iter().map(&mut number).collect();
        let says: Vec<usize> = new.iter().map(&mut number).collect();
        let mut all: Vec<Saying> = Vec::new();
        all.resize_with(numbers.len(), Saying::default);
        for (place, says) in said.iter().enumerate() {
            let saying = &mut all[*says];
            saying.places.push(place);
            saying.is_marked = is_marked(old[place]);
            saying.tells = saying.places.len() == 1 && spoken(old[place]) > 0 && tells(place);
        }
        says.iter().for_each(|says| all[*says].now += 1);
        let mut parts = Self {
            from: vec![None; new.len()],
            taken: vec![false; old.len()],
            near: None,
            old,
            new,
            said,
            says,
            all,
        };
        parts.near = parts.nearest();
        parts
    }

    /// Finds which part each was, where it can have been no other.
    fn know_again(&mut self) {
        for at in 0..self.new.len() {
            let saying = &self.all[self.says[at]];
            if saying.tells && saying.now == 1 {
                self.was(at, saying.places[0]);
            }
        }
        self.closest();
        self.in_their_places(0..self.old.len(), 0..self.new.len());
    }

    fn was(&mut self, at: usize, was: usize) {
        if self.from[at].is_none() && !self.taken[was] {
            (self.from[at], self.taken[was]) = (Some(was), true);
        }
    }

    fn nearest(&self) -> Option<Vec<Vec<(usize, usize)>>> {
        let said = self.all.iter().take_while(|it| !it.places.is_empty());
        let said: Vec<HashMap<u32, (usize, bool)>> =
            said.map(|it| counted(self.old[it.places[0]])).collect();
        let mut stands: HashMap<u32, usize> = HashMap::new();
        for name in said.iter().flat_map(HashMap::keys) {
            *stands.entry(*name).or_default() += 1;
        }
        let tells = |name: &u32, is_mark: bool| !is_mark && stands[name] == 1;
        // Something is found by what tells it from the rest, where there is such a word.
        let mut found_by: HashMap<u32, Vec<usize>> = HashMap::new();
        for (says, words) in said.iter().enumerate() {
            let has_own = words.iter().any(|(name, (_, mark))| tells(name, *mark));
            let finds = |(name, (_, mark)): &(&u32, &(usize, bool))| match has_own {
                true => tells(name, *mark),
                false => !mark,
            };
            for (name, _) in words.iter().filter(finds) {
                found_by.entry(*name).or_default().push(says);
            }
        }
        let (mut near, mut steps) = (Vec::with_capacity(self.new.len()), 0);
        for (part, says) in self.new.iter().zip(&self.says) {
            if *says < said.len() {
                near.push(vec![(*says, 0)]);
                continue;
            }
            let here = counted(part);
            let found = here.keys().filter_map(|name| found_by.get(name));
            let found: HashSet<usize> = found.flatten().copied().collect();
            let mut close = Vec::new();
            for says in found {
                steps += said[says].len();
                // In all, without the marks, and of what tells it from the rest.
                let (mut all, mut words, mut own) = ((0, 0), (0, 0), (0, 0));
                for (name, (times, is_mark)) in &said[says] {
                    let both = here.get(name).map_or(0, |(now, _)| *now.min(times));
                    let add = |sum: &mut (usize, usize)| {
                        *sum = (sum.0 + both, sum.1 + times);
                    };
                    add(&mut all);
                    if !is_mark {
                        add(&mut words);
                    }
                    if tells(name, *is_mark) {
                        add(&mut own);
                    }
                }
                let telling = if own.1 > 0 { own } else { words };
                if 2 * telling.0 > telling.1 && 2 * words.0 >= words.1 {
                    close.push((says, all.1 + part.len() - 2 * all.0));
                }
            }
            if steps > STEPS_MOST {
                return None;
            }
            near.push(close);
        }
        Some(near)
    }

    /// A part that was changed is the one it is closest to, if nothing else is as close to that
    /// one, and if it has the most of no other that has marks: then the two may have been put
    /// together.
    fn closest(&mut self) {
        let Some(near) = self.near.take() else {
            return;
        };
        let mut nearest = vec![(usize::MAX, 0_usize); self.all.len()];
        for (says, apart) in near.iter().flatten() {
            let (least, times) = &mut nearest[*says];
            match apart.cmp(least) {
                Ordering::Less => (*least, *times) = (*apart, 1),
                Ordering::Equal => *times += 1,
                Ordering::Greater => {}
            }
        }
        for (at, near) in near.iter().enumerate() {
            let Some((says, apart)) = near.iter().min_by_key(|(_, apart)| *apart) else {
                continue;
            };
            let mut others = near.iter().filter(|(other, _)| other != says);
            let is_alone = others.all(|(other, far)| far > apart && !self.all[*other].is_marked);
            let is_nearest = nearest[*says] == (*apart, 1) && *apart > 0;
            if self.all[*says].tells && is_nearest && is_alone {
                self.was(at, self.all[*says].places[0]);
            }
        }
        self.near = Some(near);
    }

    /// What stands under every name, or is nothing but marks, is known by where it stands: between
    /// the same two that are known, and by nothing else. `was` and `is` are looked at; what is
    /// known to come from elsewhere belongs to neither. Beside something that may be two put
    /// together nothing is known: it may belong to either.
    fn in_their_places(&mut self, was: Range<usize>, is: Range<usize>) {
        let (mut first, mut begins) = (was.start, is.start);
        for end in is.start..=is.end {
            let until = match (end < is.end).then(|| self.from[end]) {
                Some(None) => continue,
                Some(Some(known)) if was.contains(&known) => known,
                _ => was.end,
            };
            let before = begins.checked_sub(1).filter(|at| is.contains(at));
            let beside = before.into_iter().chain(is.contains(&end).then_some(end));
            if !beside.into_iter().any(|at| self.may_be_two(at)) {
                self.between(first..until, begins..end);
            }
            (first, begins) = (until + 1, end + 1);
        }
    }

    fn may_be_two(&self, at: usize) -> bool {
        self.near.as_ref().is_some_and(|near| near[at].len() > 1)
    }

    /// Of each there have to be as many as there were. Not where something went from between them,
    /// if only elsewhere, and something came, and not where something of the old text was copied.
    fn between(&mut self, was: Range<usize>, is: Range<usize>) {
        let Some(near) = &self.near else {
            return;
        };
        let mut both: HashMap<usize, (Vec<usize>, Vec<usize>)> = HashMap::new();
        for was in was.clone().filter(|was| !self.taken[*was]) {
            both.entry(self.said[was]).or_default().0.push(was);
        }
        let (mut came, mut copied, mut unclear) = (false, false, HashSet::new());
        for at in is {
            let here = near[at].iter().map(|(says, _)| *says);
            let here: Vec<usize> = here.filter(|says| both.contains_key(says)).collect();
            match here.as_slice() {
                [] if self.all[self.says[at]].places.is_empty() => came = true,
                [] => copied = true,
                [says] if !self.may_be_two(at) => both.entry(*says).or_default().1.push(at),
                _ => {
                    unclear.extend(here);
                    came = true;
                }
            }
        }
        both.retain(|says, _| !unclear.contains(says));
        let mut went = was.into_iter().any(|was| self.taken[was]);
        for (says, (old, new)) in &both {
            went |= old.len() > new.len();
            came |= old.len() < new.len();
            let same = new.iter().filter(|at| self.says[**at] == *says);
            copied |= old.len() < same.count();
        }
        if copied || (went && came) {
            return;
        }
        for (old, new) in both
            .into_values()
            .filter(|(old, new)| old.len() == new.len())
        {
            old.into_iter()
                .zip(new)
                .for_each(|(was, at)| self.was(at, was));
        }
    }
}

// ---- the parts of a text -----------------------------------------------------------------------

struct Text {
    words: Vec<Word>,
    lines: Vec<Line>,
    /// What stands beside each mark in its line, by where the mark begins.
    beside: HashMap<usize, Beside>,
}

/// A line that has words.
struct Line {
    words: Range<usize>,
    /// It is the first one, or a line without words stands before it.
    begins: bool,
    /// The same stood in another line as well. What was written twice only now is a copy.
    repeats: bool,
    is_marked: bool,
    is_heading: bool,
}

impl Text {
    fn read(text: &str, names: &mut Names) -> Self {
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

    fn line(&self, at: usize) -> &[Word] {
        &self.words[self.lines[at].words.clone()]
    }

    /// The words of each of these parts, which are lines that follow each other.
    fn said(&self, parts: &[Range<usize>]) -> Vec<&[Word]> {
        let words = |part: &Range<usize>| {
            self.lines[part.start].words.start..self.lines[part.end - 1].words.end
        };
        parts.iter().map(|part| &self.words[words(part)]).collect()
    }

    fn says(&self, at: usize) -> Vec<u32> {
        self.line(at).iter().map(|word| word.name).collect()
    }
}

/// A heading of a text, or of a page.
fn is_heading(line: &str) -> bool {
    let line = line.trim_start();
    let level = line.strip_prefix("<h").and_then(|rest| rest.chars().next());
    line.starts_with('#') || level.is_some_and(|level| level.is_ascii_digit())
}

fn find_what_repeats(old: &mut Text, new: &mut Text) {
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
enum Apart {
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
    fn next(self) -> Self {
        match self {
            Self::Sections => Self::Paragraphs,
            Self::Paragraphs => Self::Entries,
            Self::Entries => Self::Named,
            Self::Named | Self::Lines => Self::Lines,
        }
    }

    /// Both texts in parts, each in the same way. A part is lines that follow each other.
    fn parts(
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

/// Two texts, and which line of the one each line of the other was.
struct Lines<'a> {
    old: &'a Text,
    new: &'a Text,
    each: Parts<'a>,
}

impl<'a> Lines<'a> {
    fn read(old: &'a Text, new: &'a Text) -> Self {
        let each = |text: &'a Text| (0..text.lines.len()).map(|at| text.line(at)).collect();
        let each = Parts::read(each(old), each(new), |_| true);
        let mut lines = Self { old, new, each };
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
        let mut parts = Parts::read(self.old.said(&was), self.new.said(&is), tells);
        parts.know_again();
        for (part, known) in is.into_iter().zip(parts.from) {
            if let Some(known) = known {
                self.look(was[known].clone(), part, apart.next());
            }
        }
    }
}

// ---- the marks of a text -----------------------------------------------------------------------

/// Where a mark stood in one text, and where it stands in the other.
pub(super) type Pair = (Range<usize>, Range<usize>);

/// The marks of `before` that still stand in `after`, in the order they have there.
pub(super) fn still_there(before: &str, after: &str) -> Vec<Pair> {
    let mut names = Names::default();
    let mut old = Text::read(before, &mut names);
    let mut new = Text::read(after, &mut names);
    find_what_repeats(&mut old, &mut new);
    let lines = Lines::read(&old, &new);
    let mut found = Found::default();
    for (at, was) in lines.each.from.iter().enumerate() {
        if let Some(was) = was {
            let (was, is) = (old.line(*was), new.line(at));
            for (mark, now) in between(was, is, false) {
                found.add(&was[mark], &is[now]);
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
    let times = |words: &HashMap<u32, (usize, bool)>, name: &u32| {
        words.get(name).map_or(0, |(times, _)| *times)
    };
    let more = |name: &&u32| times(&is, name) > times(&was, name);
    let went = was.keys().any(|name| times(&is, name) < times(&was, name));
    (several && was.keys().any(|name| more(&name))) || (went && is.keys().any(|name| more(&name)))
}

/// The marks that stand between the same two words as they did, as many of a kind as there were.
/// `all`: only if that is so for every mark there is, no word stands on another side of another,
/// and nobody else can have come to stand beside one of them.
fn between(old: &[Word], new: &[Word], all: bool) -> Vec<(usize, usize)> {
    let once = |words: &[Word]| {
        let mut once: HashMap<u32, Option<usize>> = HashMap::new();
        for (at, word) in words.iter().enumerate().filter(|(_, word)| !word.is_mark) {
            let place = once.entry(word.name).or_insert(Some(at));
            *place = place.filter(|first| *first == at);
        }
        once
    };
    let (was, is) = (once(old), once(new));
    let in_both = new.iter().enumerate().filter_map(|(at, word)| {
        is.get(&word.name).copied().flatten()?;
        Some((was.get(&word.name).copied().flatten()?, at))
    });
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
    /// still, no line with marks may be there twice, every mark has to be one that can be told, and
    /// each has to stand beside a word it stood beside.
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
                let tells = |word: &&Word| !word.is_mark && in_all[&word.name].0 == 1;
                let (stays, gone): (Vec<&Word>, Vec<&Word>) =
                    (was.iter().filter(tells)).partition(|word| there.contains_key(&word.name));
                let pairs = between(&was, &is, true);
                let is_right = |(mark, now): &(usize, usize)| {
                    let (was, is_now) = (old.beside[&was[*mark].at.start], beside(&is, *now));
                    let same = |side: usize| was[side].is_some() && was[side] == is_now[side];
                    self.is.contains(&is[*now].at.start) || same(0) || same(1)
                };
                if stays.len() > gone.len() && pairs.iter().all(is_right) {
                    for (mark, now) in pairs {
                        self.add(&was[mark], &is[now]);
                    }
                }
            }
            (begins, first) = (end + 1, until + 1);
        }
    }
}

/// The word before something and the word after it, where these are no marks.
type Beside = [Option<u32>; 2];

fn beside(words: &[Word], at: usize) -> Beside {
    [at.checked_sub(1), Some(at + 1)].map(|at| {
        let word = words.get(at?).filter(|word| !word.is_mark);
        word.map(|word| word.name)
    })
}

#[cfg(test)]
#[path = "marks_tests.rs"]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
