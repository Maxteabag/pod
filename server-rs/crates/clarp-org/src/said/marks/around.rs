//! What stands around an address: the name over it or under it, and its heading. Its own line may
//! say no more than that it is one, of whoever that is.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::slice;

use super::Lines;
use super::parts::{self, Change};
use super::text::{Near, Side, Text, Word};

/// So many lines with a mark are taken for what belongs to one name that stands over them all.
const TOGETHER_MOST: usize = 8;

/// An address in both texts, and whose it is.
struct Around<'a> {
    lines: &'a Lines<'a>,
    whose: &'a [u32],
    /// What its own line said, and what that says now.
    own: HashSet<u32>,
    here: HashSet<u32>,
}

impl Lines<'_> {
    /// Whether an address stands under another name than it did. It goes by its heading and by
    /// what stands over it, and where nothing does by what stands under it.
    pub(super) fn is_beside_another(&self, was: usize, at: usize) -> bool {
        let line = &self.old.lines[was];
        if !line.reaches {
            return false;
        }
        let around = Around {
            lines: self,
            whose: &line.whose,
            own: parts::said(self.old.line(was)),
            here: parts::said(self.new.line(at)),
        };
        let headings = self.old.heading(was).zip(self.new.heading(at));
        let change = headings.map(|(old, new)| around.change(&[old], &[new], &around.here));
        if change.is_some_and(|change| self.each.is_anothers(&line.whose, &change)) {
            return true;
        }
        let sides = [Side::Over, Side::Under].map(|side| self.beside(was, at, side));
        let has_lost_its_name = |(old, new): &(Vec<Near>, Vec<Near>)| {
            let change = around.change(old, new, &around.here);
            self.each.has_lost_its_name(&line.whose, &change)
        };
        if sides.iter().any(has_lost_its_name) {
            return true;
        }
        // Of several lines that say the same, each is known by what stands over it, or under it
        // where that is as it was.
        let [over, under] = &sides;
        let goes_with = |(old, new): &(Vec<Near>, Vec<Near>)| {
            let nearest = old.first().zip(new.first());
            nearest.is_some_and(|(was, at)| self.each.said[was.line] == self.each.says[at.line])
        };
        let is_named = |(old, _): &(Vec<Near>, Vec<Near>)| old.iter().any(|near| near.is_whole);
        let repeats = self.each.all[self.each.said[was]].places.len() > 1;
        let is_known_by_place = is_named(over) && repeats && !goes_with(under);
        let side = sides.into_iter().find(is_named);
        side.is_some_and(|(old, new)| around.has_another_name(old, new, is_known_by_place))
    }

    fn is_gone(&self, near: &Near) -> bool {
        self.each.all[self.each.said[near.line]].now == 0
    }

    fn is_new(&self, near: &Near) -> bool {
        self.each.all[self.each.says[near.line]].places.is_empty()
    }

    /// What stood on this side of a line, and what stands there now, the nearest first. Where a
    /// line with a mark stood right over it and still does, both are of the same one, as a number
    /// and an address: what stands over the two says whose they are. Of the last line with a mark
    /// only what was changed counts.
    fn beside(&self, mut was: usize, mut at: usize, side: Side) -> (Vec<Near>, Vec<Near>) {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        let most = match side {
            Side::Over => TOGETHER_MOST,
            Side::Under => 1,
        };
        for _ in 0..most {
            let is_taken_out = |line: usize| self.each.is_taken_out(line);
            let is_put_in = |line: usize| self.each.is_put_in(line);
            old.extend(self.old.beside_line(was, side, is_taken_out));
            new.extend(self.new.beside_line(at, side, is_put_in));
            let last = old.last().zip(new.last());
            // Of several that say the same it may not be known which each was.
            let is_same = |(was, at): &(&Near, &Near)| {
                self.each.from[at.line] == Some(was.line)
                    || self.each.says[at.line] == self.each.said[was.line]
            };
            let is_named = old.iter().any(|near| near.is_whole);
            let Some((next, next_now)) = last.filter(is_same).filter(|_| !is_named) else {
                break;
            };
            (was, at) = (next.line, next_now.line);
        }
        old.retain(|near| near.is_whole || self.is_gone(near));
        new.retain(|near| near.is_whole || self.is_new(near));
        (old, new)
    }
}

impl Around<'_> {
    /// The words of these, as they follow each other. What the address's own line said tells
    /// nothing of what stands around it.
    fn words(&self, text: &Text, near: &[Near]) -> Vec<Word> {
        let mut places: Vec<Range<usize>> = near.iter().map(|it| it.words.clone()).collect();
        places.sort_by_key(|it| it.start);
        let words = places.into_iter().flat_map(|it| &text.words[it]);
        let words = words.filter(|word| !self.own.contains(&word.name));
        words.cloned().collect()
    }

    fn change(&self, old: &[Near], new: &[Near], near: &HashSet<u32>) -> Change {
        let (old, new) = (
            self.words(self.lines.old, old),
            self.words(self.lines.new, new),
        );
        Change::new(&old, &new, near)
    }

    /// Whether somebody else may be named there now. A line that only went elsewhere is no other
    /// name: those were written anew. Not so where its place is all that an address is known by.
    fn has_another_name(
        &self,
        mut old: Vec<Near>,
        mut new: Vec<Near>,
        is_known_by_place: bool,
    ) -> bool {
        let Lines {
            old: was,
            new: is,
            each,
            ..
        } = self.lines;
        let stood = parts::said(&self.words(was, &old));
        // What stood over it may stand in its own line now. What went elsewhere as it was has left
        // its place to what was written there.
        let stands = &parts::said(&self.words(is, &new)) | &self.here;
        let stays = stood.is_subset(&stands);
        // What one of these lines said before it was changed did not come there. A name by itself
        // is not what became of a line with that name and its address.
        let said = old.iter().map(|near| {
            let words = self.words(was, slice::from_ref(near));
            ((each.said[near.line], near.is_whole), parts::said(&words))
        });
        let said: HashMap<(usize, bool), HashSet<u32>> = said.collect();
        let came = |near: &Near| {
            let mut came = parts::said(&self.words(is, slice::from_ref(near)));
            let made_of = each.made_of(near.line);
            for said in made_of.filter_map(|says| said.get(&(says, near.is_whole))) {
                came.retain(|word| !said.contains(word));
            }
            came
        };
        let is_another = |old: &[Near], new: &[Near]| {
            let mut change = self.change(old, new, &stands);
            change.is_more &= stays;
            let came: HashSet<u32> = new.iter().flat_map(came).collect();
            change.came.retain(|word| came.contains(word));
            each.is_anothers(self.whose, &change)
                || (change.is_more && each.names_another(self.whose, &change.instead))
        };
        let before: HashSet<usize> = old.iter().map(|near| each.said[near.line]).collect();
        let now: HashSet<usize> = new.iter().map(|near| each.says[near.line]).collect();
        let has_left = |near: &Near| !now.contains(&each.said[near.line]);
        let has_come = |near: &Near| !before.contains(&each.says[near.line]);
        old.retain(|near| self.lines.is_gone(near) || (is_known_by_place && has_left(near)));
        new.retain(|near| self.lines.is_new(near) || (is_known_by_place && has_come(near)));
        let nearest = old.get(..1).zip(new.get(..1));
        nearest.is_some_and(|(old, new)| is_another(old, new)) || is_another(&old, &new)
    }
}
