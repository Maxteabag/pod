//! Parts of a text, or the entries of a list, that are known again after somebody else changed them.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::text::{Word, counted, is_marked, spoken};

/// So often it is looked up where a word stands, for the parts that were changed. In a text that
/// is very long and was changed throughout, those are not known again.
const STEPS_MOST: usize = 20_000_000;

/// Something that is said in a part, or in several.
#[derive(Default)]
pub(super) struct Saying {
    /// Which parts said it, and how many do now.
    pub(super) places: Vec<usize>,
    now: usize,
    pub(super) is_marked: bool,
    /// It can be known by what it says. What stands under every name cannot.
    tells: bool,
}

/// The parts of a text or the entries of a list, before and after somebody else changed it.
pub(super) struct Parts<'a> {
    old: Vec<&'a [Word]>,
    new: Vec<&'a [Word]>,
    /// What each of them says, as the place of it in `all`.
    said: Vec<usize>,
    says: Vec<usize>,
    pub(super) all: Vec<Saying>,
    /// What each of the new ones has the most of, and how many words are not the same: more than
    /// half of what tells it from the rest. A list says much the same of everybody, and only a
    /// name says of whom. `None`: there is too much to tell.
    pub(super) near: Option<Vec<Vec<(usize, usize)>>>,
    /// Which part each of the new ones was, and of which of the old ones that is known.
    pub(super) from: Vec<Option<usize>>,
    taken: Vec<bool>,
}

impl<'a> Parts<'a> {
    pub(super) fn read(
        old: Vec<&'a [Word]>,
        new: Vec<&'a [Word]>,
        tells: impl Fn(usize) -> bool,
    ) -> Self {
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
