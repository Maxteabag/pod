//! Parts of a text, or the entries of a list, that are known again after somebody else changed them.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::text::{Names, Word, counted, in_order, is_marked, spoken};

/// So often it is looked up where a word stands, for the parts that were changed. In a text that
/// is very long and was changed throughout, those are not known again.
const STEPS_MOST: usize = 20_000_000;

/// A part of a text, or an entry of a list.
pub(super) struct Part<'a> {
    pub(super) words: &'a [Word],
    /// The same for two that look the same.
    pub(super) looks: u64,
    /// What was taken out of it, if all of that is one's. Nothing: it is not asked whose it is.
    pub(super) whose: Vec<u32>,
}

/// What a part says, and how it looks where signs alone tell one from another.
type Kind = (usize, Option<u64>);

/// Something that is said in a part, or in several.
#[derive(Default)]
pub(super) struct Saying {
    /// Which parts said it, and how many do now.
    pub(super) places: Vec<usize>,
    pub(super) now: usize,
    pub(super) is_marked: bool,
    /// It can be known by what it says. What stands under every name cannot.
    tells: bool,
    /// Not all of those parts looked the same: signs alone tell one from another.
    differs: bool,
}

/// What a word stood with.
#[derive(Default)]
struct With {
    /// How many parts had it, and how many of those were somebody's.
    parts: usize,
    owned: usize,
    /// How often it stood in all of them, and how often it stands there now.
    times: [usize; 2],
    /// What was taken out of every one of these. A name stands with its own address, and a word
    /// that many use with none that would be in all of them.
    all: Vec<u32>,
}

impl With {
    /// Whether it says whose these are: it stood with nobody else's.
    fn says_it_is(&self, whose: &HashSet<u32>) -> bool {
        match self.owned {
            0 => self.parts == 1,
            _ => self.all.iter().any(|it| whose.contains(it)),
        }
    }

    /// Whether it was taken from somebody else and stands here now. Of no one's own it is enough
    /// that it stands there no more.
    fn is_from_another(&self, whose: &HashSet<u32>) -> bool {
        let is_moved = self.times[1] <= self.times[0];
        match self.owned {
            0 => self.parts > 0 && is_moved,
            _ if self.all.is_empty() || self.says_it_is(whose) => false,
            owned => owned > 1 || is_moved,
        }
    }

    /// Whether it is what somebody else is called, if it stands nowhere but with them.
    fn names_another(&self, whose: &HashSet<u32>) -> bool {
        match self.owned {
            0 => self.parts == 1,
            _ => !self.all.is_empty() && !self.says_it_is(whose),
        }
    }
}

/// What somebody made of a line, or of what stands beside one.
pub(super) struct Change {
    /// What is said there now.
    is: HashSet<u32>,
    /// What of that was not there before.
    pub(super) came: HashSet<u32>,
    /// What was there, and stands nowhere near it now.
    went: HashSet<u32>,
    /// All that was there still is.
    pub(super) is_more: bool,
    /// What came to stand among that, and not before it or behind it.
    pub(super) among: HashSet<u32>,
    /// What of that came in the place of something that stands elsewhere among it now.
    pub(super) instead: HashSet<u32>,
}

impl Change {
    /// What these words became. `near`: what stands near them now.
    pub(super) fn new(old: &[Word], new: &[Word], near: &HashSet<u32>) -> Self {
        let (was, is) = (said(old), said(new));
        let is_more = was.is_subset(&is);
        let went = (was.iter()).filter(|word| !is.contains(word) && !near.contains(word));
        let [among, instead] = if is_more {
            among(old, new)
        } else {
            Default::default()
        };
        Self {
            went: went.copied().collect(),
            came: &is - &was,
            among,
            instead,
            is_more,
            is,
        }
    }
}

/// The parts of a text or the entries of a list, before and after somebody else changed it.
pub(super) struct Parts<'a> {
    pub(super) old: Vec<Part<'a>>,
    new: Vec<Part<'a>>,
    /// What each of them says, as the place of it in `all`.
    pub(super) said: Vec<usize>,
    pub(super) says: Vec<usize>,
    pub(super) all: Vec<Saying>,
    /// What each of the new ones has the most of, and how many words are not the same: more than
    /// half of what tells it from the rest. A list says much the same of everybody, and only a
    /// name says of whom. `None`: there is too much to tell.
    pub(super) near: Option<Vec<Vec<(usize, usize)>>>,
    /// Which part each of the new ones was, and of which of the old ones that is known.
    pub(super) from: Vec<Option<usize>>,
    taken: Vec<bool>,
    names: &'a Names,
    /// What each word of the old ones stood with. `None`: there is too much to tell.
    with: Option<HashMap<u32, With>>,
    /// The words of all that is new or was changed.
    came: HashSet<u32>,
}

impl<'a> Parts<'a> {
    pub(super) fn read(
        old: Vec<Part<'a>>,
        new: Vec<Part<'a>>,
        names: &'a Names,
        tells: impl Fn(usize) -> bool,
    ) -> Self {
        let mut numbers: HashMap<Vec<u32>, usize> = HashMap::new();
        let mut number = |part: &Part<'_>| {
            let next = numbers.len();
            let says = part.words.iter().map(|word| word.name).collect();
            *numbers.entry(says).or_insert(next)
        };
        let said: Vec<usize> = old.iter().map(&mut number).collect();
        let says: Vec<usize> = new.iter().map(&mut number).collect();
        let mut all: Vec<Saying> = Vec::new();
        all.resize_with(numbers.len(), Saying::default);
        for (place, says) in said.iter().enumerate() {
            let saying = &mut all[*says];
            let first = saying.places.first();
            saying.differs |= first.is_some_and(|first| old[*first].looks != old[place].looks);
            saying.places.push(place);
            saying.is_marked = is_marked(old[place].words);
            saying.tells = saying.places.len() == 1 && spoken(old[place].words) > 0 && tells(place);
        }
        says.iter().for_each(|says| all[*says].now += 1);
        let came = new.iter().zip(&says);
        let came = came.filter(|(_, says)| all[**says].places.is_empty());
        let came = came.flat_map(|(part, _)| part.words).map(|word| word.name);
        let mut parts = Self {
            with: stood_with(&old, &new),
            came: came.collect(),
            from: vec![None; new.len()],
            taken: vec![false; old.len()],
            near: None,
            names,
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
    pub(super) fn know_again(&mut self) {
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
        let (old, new) = (&self.old[was], &self.new[at]);
        let is_changed = self.said[was] != self.says[at] && !old.whose.is_empty();
        if self.from[at].is_none()
            && !self.taken[was]
            && !(is_changed && self.is_anothers(&old.whose, &changed(old.words, new.words)))
        {
            (self.from[at], self.taken[was]) = (Some(was), true);
        }
    }

    /// Whether another may stand here now than who stood here, so that the mark beside them may be
    /// of either. Some word went for that, and another one came.
    ///
    /// An address mostly has a name in it: then it is known whose it is. Where that does not help,
    /// two may have changed places: the word that went says whose this was, and stands now in
    /// something else that was changed. Or the one that came was taken from somebody else.
    pub(super) fn is_anothers(&self, whose: &[u32], change: &Change) -> bool {
        // Where all that was there still is, its names tell nothing of who was put in among it.
        let came = match change.is_more {
            true => &change.among,
            false => &change.came,
        };
        if came.is_empty() {
            return false;
        }
        let is_known = || self.is_known_as_anothers(whose, change);
        if let Some(is_known) = (!change.is_more).then(is_known).flatten() {
            return is_known;
        }
        let Some(with) = &self.with else {
            return true;
        };
        let whose: HashSet<u32> = whose.iter().copied().collect();
        let with = |word: &u32| with.get(word);
        let says_it_is = |word: &u32| with(word).is_some_and(|it| it.says_it_is(&whose));
        let is_from_another = |word: &u32| with(word).is_some_and(|it| it.is_from_another(&whose));
        let is_elsewhere = |word: &u32| self.came.contains(word) && says_it_is(word);
        change.went.iter().any(is_elsewhere) || came.iter().any(is_from_another)
    }

    /// Whether one of these words is what somebody else is called, if only in a copy.
    pub(super) fn names_another(&self, whose: &[u32], words: &HashSet<u32>) -> bool {
        let whose: HashSet<u32> = whose.iter().copied().collect();
        let with = |word: &u32| self.with.as_ref().and_then(|with| with.get(word));
        let names_another = |word| with(word).is_some_and(|it| it.names_another(&whose));
        words.iter().any(names_another)
    }

    /// The same as far as the names tell it that stand in the addresses. `None`: they do not.
    fn is_known_as_anothers(&self, whose: &[u32], change: &Change) -> Option<bool> {
        let is_theirs = |word: &u32| self.names.is_in(*word, whose);
        let is_others = |word: &u32| self.names.is_in_any(*word) && !is_theirs(word);
        if self.has_lost_its_name(whose, change) || change.came.iter().any(is_others) {
            return Some(true);
        }
        let whose: HashSet<u32> = whose.iter().copied().collect();
        let tells = |word: &&u32| {
            let with = self.with.as_ref().and_then(|with| with.get(word));
            with.is_some_and(|it| it.says_it_is(&whose))
        };
        let stands = change.is.iter().filter(tells);
        let stands = stands.flat_map(|word| self.names.addresses(*word));
        whose.is_subset(&stands.copied().collect()).then_some(false)
    }

    /// Whether the name that one of these addresses has stood here and does no more, where
    /// something else stands now.
    pub(super) fn has_lost_its_name(&self, whose: &[u32], change: &Change) -> bool {
        let is_theirs = |word: &u32| self.names.is_in(*word, whose);
        !change.came.is_empty() && change.went.iter().any(is_theirs)
    }

    fn nearest(&self) -> Option<Vec<Vec<(usize, usize)>>> {
        let all = self.all.iter().take_while(|it| !it.places.is_empty());
        let all: Vec<&Part<'_>> = all.map(|it| &self.old[it.places[0]]).collect();
        let said: Vec<HashMap<u32, (usize, &Word)>> =
            all.iter().map(|part| counted(part.words)).collect();
        let mut stands: HashMap<u32, usize> = HashMap::new();
        for name in said.iter().flat_map(HashMap::keys) {
            *stands.entry(*name).or_default() += 1;
        }
        // What tells each from the rest: a word of its own. Best of all a name that its address
        // has, and last of all its number in a list.
        let tells = all.iter().zip(&said).map(|(part, words)| {
            let own = words.values().map(|(_, word)| *word);
            let own = own.filter(|word| !word.is_mark && stands[&word.name] == 1);
            let own: Vec<&Word> = own.collect();
            let those = |counts: &dyn Fn(&Word) -> bool| {
                let those = own.iter().filter(|word| counts(word));
                Some(those.map(|word| word.name).collect::<HashSet<u32>>())
                    .filter(|it| !it.is_empty())
            };
            those(&|word| self.names.is_in(word.name, &part.whose))
                .or_else(|| those(&|word| !word.is_number))
                .or_else(|| those(&|_| self.names.numbers_tell))
                .unwrap_or_default()
        });
        let tells: Vec<HashSet<u32>> = tells.collect();
        // Something is found by that, where there is such a word.
        let mut found_by: HashMap<u32, Vec<usize>> = HashMap::new();
        for (says, words) in said.iter().enumerate() {
            let own = &tells[says];
            let finds = |word: &&Word| match own.is_empty() {
                true => !word.is_mark,
                false => own.contains(&word.name),
            };
            for word in words.values().map(|(_, word)| *word).filter(finds) {
                found_by.entry(word.name).or_default().push(says);
            }
        }
        let (mut near, mut steps) = (Vec::with_capacity(self.new.len()), 0);
        for (part, says) in self.new.iter().zip(&self.says) {
            if *says < said.len() {
                near.push(vec![(*says, 0)]);
                continue;
            }
            let here = counted(part.words);
            let found = here.keys().filter_map(|name| found_by.get(name));
            let found: HashSet<usize> = found.flatten().copied().collect();
            let mut close = Vec::new();
            for says in found {
                steps += said[says].len();
                // In all, without the marks, and of what tells it from the rest.
                let (mut all, mut words, mut own) = ((0, 0), (0, 0), (0, 0));
                for (name, (times, word)) in &said[says] {
                    let both = here.get(name).map_or(0, |(now, _)| *now.min(times));
                    let add = |sum: &mut (usize, usize)| {
                        *sum = (sum.0 + both, sum.1 + times);
                    };
                    add(&mut all);
                    if !word.is_mark {
                        add(&mut words);
                    }
                    if tells[says].contains(name) {
                        add(&mut own);
                    }
                }
                let telling = if own.1 > 0 { own } else { words };
                if 2 * telling.0 > telling.1 && 2 * words.0 >= words.1 {
                    close.push((says, all.1 + part.words.len() - 2 * all.0));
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
            // What stands there as it did was not put together with anything.
            let gone = near.iter().filter(|(says, _)| self.all[*says].now == 0);
            let Some((says, apart)) = gone.clone().min_by_key(|(_, apart)| *apart) else {
                continue;
            };
            let mut others = gone.filter(|(other, _)| other != says);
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
    pub(super) fn in_their_places(&mut self, was: Range<usize>, is: Range<usize>) {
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

    /// What those said that this new one has the most of.
    pub(super) fn made_of(&self, at: usize) -> impl Iterator<Item = usize> {
        let near = self.near.iter().flat_map(move |near| &near[at]);
        near.map(|(says, _)| *says)
    }

    /// Whether this old one is gone, as far as it is known.
    pub(super) fn is_taken_out(&self, was: usize) -> bool {
        self.all[self.said[was]].now == 0 && !self.taken[was]
    }

    /// Whether this new one has the most of no old one: somebody put it in.
    pub(super) fn is_put_in(&self, at: usize) -> bool {
        self.near.as_ref().is_some_and(|near| near[at].is_empty())
    }

    /// Of each there have to be as many as there were. Not where something went from between them,
    /// if only elsewhere, and something came, not where something of the old text was copied, and
    /// not beside something that may be two put together. What signs alone tell from another is one
    /// of its own.
    fn between(&mut self, was: Range<usize>, is: Range<usize>) {
        let Some(near) = &self.near else {
            return;
        };
        let each = |says: usize, part: &Part<'_>| -> Kind {
            let looks = self.all[says].differs.then_some(part.looks);
            (says, looks)
        };
        let mut both: HashMap<Kind, (Vec<usize>, Vec<usize>)> = HashMap::new();
        let mut all = HashSet::new();
        for was in was.clone().filter(|was| !self.taken[*was]) {
            let says = self.said[was];
            let (old, _) = both.entry(each(says, &self.old[was])).or_default();
            old.push(was);
            all.insert(says);
        }
        let (mut came, mut copied) = (false, false);
        for at in is {
            let here = near[at].iter().map(|(says, _)| *says);
            let here: Vec<usize> = here.filter(|says| all.contains(says)).collect();
            match here.as_slice() {
                [] if self.all[self.says[at]].places.is_empty() => came = true,
                [] => copied = true,
                [says] if !self.may_be_two(at) => {
                    let (_, new) = both.entry(each(*says, &self.new[at])).or_default();
                    new.push(at);
                }
                _ => return,
            }
        }
        let mut went = was.into_iter().any(|was| self.taken[was]);
        for ((says, _), (old, new)) in &both {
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

/// What somebody made of these words, where nothing is known of what stands near them.
pub(super) fn changed(old: &[Word], new: &[Word]) -> Change {
    Change::new(old, new, &HashSet::new())
}

/// What came to stand among these words, of which all are there still, and what of that came in the
/// place of one that stands elsewhere among them now. What was put before them all or behind them is
/// beside them.
fn among(old: &[Word], new: &[Word]) -> [HashSet<u32>; 2] {
    let (mut among, mut instead) = (HashSet::new(), HashSet::new());
    let (mut first, mut first_new) = (0, 0);
    let ends = (old.len(), new.len());
    for (end, end_new) in in_order(old, new).into_iter().chain([ends]) {
        let (was, is) = (said(&old[first..end]), said(&new[first_new..end_new]));
        let (came, is_outside) = (&is - &was, first_new == 0 || end_new == new.len());
        if !was.is_subset(&is) {
            instead.extend(&came);
        }
        if !is_outside || !was.is_subset(&is) {
            among.extend(&came);
        }
        (first, first_new) = (end + 1, end_new + 1);
    }
    [among, instead]
}

/// What somebody wrote, each word once.
pub(super) fn said<'w>(words: impl IntoIterator<Item = &'w Word>) -> HashSet<u32> {
    let words = words.into_iter().filter(|word| word.is_said());
    words.map(|word| word.name).collect()
}

/// What each word of the old ones stood with. `None`: there is too much to tell.
fn stood_with(old: &[Part<'_>], new: &[Part<'_>]) -> Option<HashMap<u32, With>> {
    let (mut with, mut steps) = (HashMap::<u32, With>::new(), 0);
    for (nth, parts) in [old, new].into_iter().enumerate() {
        for word in parts.iter().flat_map(|part| part.words) {
            with.entry(word.name).or_default().times[nth] += 1;
        }
    }
    for part in old {
        let said = part.words.iter().filter(|word| word.is_said());
        let said: HashSet<u32> = said.map(|word| word.name).collect();
        for name in said {
            let with = with.entry(name).or_default();
            with.parts += 1;
            if part.whose.is_empty() {
                continue;
            }
            steps += part.whose.len() * with.all.len().max(1);
            if steps > STEPS_MOST {
                return None;
            }
            match with.owned {
                0 => with.all.clone_from(&part.whose),
                _ => with.all.retain(|it| part.whose.contains(it)),
            }
            with.owned += 1;
        }
    }
    Some(with)
}
