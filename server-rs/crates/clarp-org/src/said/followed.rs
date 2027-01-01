//! What others made of a shared artifact, brought to its owner's own version of it.
//!
//! What the others have is the owner's text with marks where something was taken out. So the
//! owner's version of what they made of it is theirs, with everything back in its place wherever
//! its mark still stands. Nothing is guessed: where a mark is gone, theirs stands.
//!
//! A Host from before this one took out more than is taken out now, and its marks may still stand
//! in what the others have. What they stand for comes back first, for both sides. From there on
//! it is as if it had never been taken out.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::{Said, lists, value_rewritten};
use crate::egress::{Scrub, scrub_egress, scrubbed_before};
use crate::merge;

/// So many places of one line are tried one by one, if they do not fit all at once.
const ONE_BY_ONE: usize = 64;
/// In so many places it is looked for where something ends that was taken out.
const ENDS_MOST: usize = 200;

/// What stands where something was taken out.
static MARK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:Bearer )?\[REDACTED:[A-Z_]+\]").ok());

/// What others made of a shared artifact, as its owner has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Followed {
    pub said: Said,
    /// Others changed or took away a place that had something taken out of it. Theirs stands
    /// there now, and what the owner wrote is in no version the others can have.
    pub gave_way: bool,
    /// What the others would see of it is what they have. Where that is not so, nobody may take it
    /// for theirs who was not told to.
    pub alike: bool,
}

impl Said {
    /// The owner's own version after others changed what they have of it. `own` is what the owner
    /// wrote, `shared` the same with something taken out, as the others had it, and `now` what
    /// they made of that. All three name files alike.
    pub fn followed(own: &Self, shared: &Self, now: &Self) -> Followed {
        let right = own.put_right(shared, shared);
        let (shared, now) = if right == *shared {
            (Cow::Borrowed(shared), Cow::Borrowed(now))
        } else {
            (Cow::Owned(right), Cow::Owned(own.put_right(shared, now)))
        };
        let mut follow = Follow::new(Back::AllOfIt);
        let said = follow.said(own, &shared, &now);
        let seen = |said: &Self| said.scrubbed(Scrub::Everything, &|_| false).0;
        Followed {
            alike: seen(&said) == seen(&now),
            gave_way: follow.gave_way,
            said,
        }
    }

    /// Whether something was taken out of `shared`, which was made of this, that is not taken out
    /// any more: a Host from before this one did that.
    pub fn is_to_be_put_right(&self, shared: &Self) -> bool {
        self.put_right(shared, shared) != *shared
    }

    /// `now`, which others made of `shared`, with everything back in its place that is not taken
    /// out of this any more.
    fn put_right(&self, shared: &Self, now: &Self) -> Self {
        Follow::new(Back::NotTakenOut).said(self, shared, now)
    }
}

/// What comes back where a mark still stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    /// What the owner wrote there.
    AllOfIt,
    /// The same as far as it is not taken out any more.
    NotTakenOut,
}

struct Follow {
    back: Back,
    gave_way: bool,
}

impl Follow {
    fn new(back: Back) -> Self {
        Self {
            back,
            gave_way: false,
        }
    }

    fn said(&mut self, own: &Said, shared: &Said, now: &Said) -> Said {
        Said {
            kind: now.kind.clone(),
            title: self.text(&own.title, &shared.title, &now.title),
            summary: self.text(&own.summary, &shared.summary, &now.summary),
            version_label: self.text(
                &own.version_label,
                &shared.version_label,
                &now.version_label,
            ),
            text: match (&own.text, &shared.text, &now.text) {
                (Some(own), Some(shared), Some(now)) => Some(self.text(own, shared, now)),
                (own, shared, now) => {
                    self.gave_way |= own != shared;
                    now.clone()
                }
            },
            payload: self.fields(&own.payload, &shared.payload, &now.payload),
        }
    }

    fn text(&mut self, own: &str, shared: &str, now: &str) -> String {
        if own == shared {
            return now.to_owned();
        }
        let Some(taken) = originals(own, shared) else {
            self.gave_way = true;
            return now.to_owned();
        };
        let (there, all) = match self.back {
            Back::AllOfIt => {
                let own = taken
                    .iter()
                    .map(|it| (it.mark.clone(), &own[it.own.clone()]));
                brought_back(shared, now, &own.collect::<Vec<_>>(), put_back)
            }
            Back::NotTakenOut => {
                let right = not_taken_out(own, shared, &taken);
                let right = right
                    .iter()
                    .map(|(mark, text)| (mark.clone(), text.as_str()));
                let put = |text: &str, back: &[Instead<'_>]| (with(text, back), true);
                brought_back(shared, now, &right.collect::<Vec<_>>(), put)
            }
        };
        self.gave_way |= !all;
        there
    }

    fn value(&mut self, own: &Value, shared: &Value, now: &Value) -> Value {
        if own == shared {
            return now.clone();
        }
        if now == shared && self.back == Back::AllOfIt {
            return own.clone();
        }
        match (own, shared, now) {
            (Value::String(own), Value::String(shared), Value::String(now)) => {
                Value::String(self.text(own, shared, now))
            }
            (Value::Object(own), Value::Object(shared), Value::Object(now)) => {
                Value::Object(self.fields(own, shared, now))
            }
            (Value::Array(own), Value::Array(shared), Value::Array(now))
                if own.len() == shared.len() =>
            {
                Value::Array(self.list(own, shared, now))
            }
            _ => {
                self.gave_way = true;
                now.clone()
            }
        }
    }

    fn fields(
        &mut self,
        own: &Map<String, Value>,
        shared: &Map<String, Value>,
        now: &Map<String, Value>,
    ) -> Map<String, Value> {
        if own == shared {
            return now.clone();
        }
        let names = names_there(own, shared);
        let mut there = Map::new();
        for (name, now) in now {
            let known = names.get(name).and_then(|called| {
                let (own, shared) = (own.get(called.own)?, shared.get(name)?);
                Some((called, own, shared))
            });
            match known {
                Some((called, own, shared)) => {
                    let name = match self.back {
                        Back::AllOfIt => called.own,
                        Back::NotTakenOut => &called.right,
                    };
                    there.insert(name.to_owned(), self.value(own, shared, now));
                }
                None => {
                    there.insert(name.clone(), now.clone());
                }
            }
        }
        for (name, called) in &names {
            let lost = !now.contains_key(name) && own.get(called.own) != shared.get(name);
            self.gave_way |= lost;
        }
        there
    }

    fn list(&mut self, own: &[Value], shared: &[Value], now: &[Value]) -> Vec<Value> {
        let came_from = lists::came_from(shared, now);
        let there = now.iter().zip(&came_from).map(|(now, from)| match from {
            Some(at) => self.value(&own[*at], &shared[*at], now),
            None => now.clone(),
        });
        let there: Vec<Value> = there.collect();
        let stayed: HashSet<usize> = came_from.into_iter().flatten().collect();
        let mut gone = (0..own.len()).filter(|at| !stayed.contains(at));
        self.gave_way |= gone.any(|at| own[at] != shared[at]);
        there
    }
}

/// What a field is called beside its name there.
struct Called<'a> {
    own: &'a str,
    /// Without what is taken out of a name now.
    right: String,
}

/// What the owner calls each field the others have. A name may have had something taken out as
/// well.
fn names_there<'a>(
    own: &'a Map<String, Value>,
    shared: &Map<String, Value>,
) -> BTreeMap<String, Called<'a>> {
    let emptied = own.keys().map(|name| (name.clone(), Value::Null));
    let emptied = Value::Object(emptied.collect());
    let called = |left: fn(&str) -> String| {
        let there = value_rewritten(&emptied, &mut |name| left(name));
        let there = there.as_object().into_iter().flat_map(Map::keys);
        there.cloned().collect::<Vec<_>>()
    };
    let now = called(|name| scrub_egress(name).scrubbed);
    let before = called(scrubbed_before);
    let mut names = BTreeMap::new();
    for ((own, now), before) in own.keys().zip(now).zip(before) {
        let (there, right) = if shared.contains_key(own) {
            (own.clone(), own.clone())
        } else if !shared.contains_key(&now) && shared.contains_key(&before) {
            (before, now)
        } else {
            (now.clone(), now)
        };
        names.entry(there).or_insert(Called { own, right });
    }
    names
}

/// Something in the place of these bytes.
type Instead<'a> = (Range<usize>, &'a str);

/// What others made of `shared`, with these in the places of its marks where those still stand, and
/// in the lines that stand elsewhere now as they were. `put` puts them into the text. The second
/// answer tells whether every one of them is there.
fn brought_back(
    shared: &str,
    now: &str,
    instead: &[Instead<'_>],
    put: fn(&str, &[Instead<'_>]) -> (String, bool),
) -> (String, bool) {
    let still = merge::still_there(shared, now);
    let (mut back, mut gone) = (Vec::new(), Vec::new());
    for (mark, text) in instead {
        match place(&still, mark) {
            Some(at) => back.push((at, *text)),
            None => gone.push(mark.start),
        }
    }
    let (there, fits) = put(now, &back);
    let (there, found) = moved(there, &lines_with(shared, instead, &gone));
    (there, fits && found)
}

/// The text with the owner's originals at their places, line by line. The second answer tells
/// whether all of them could stay: beside what somebody wrote, one may read as something else.
fn put_back(now: &str, back: &[Instead<'_>]) -> (String, bool) {
    let seen = |text: &str| scrub_egress(text).scrubbed;
    let mut there = String::with_capacity(now.len());
    let (mut begins, mut all, mut rest) = (0, true, back);
    for line in now.split_inclusive('\n') {
        let ends = begins + line.len();
        let (here, later) = rest.split_at(rest.partition_point(|(at, _)| at.start < ends));
        let mut here = from(begins, here);
        (begins, rest) = (ends, later);
        if !here.is_empty() && seen(&with(line, &here)) != seen(line) {
            all = false;
            let mut fits = Vec::new();
            for place in here.into_iter().take(ONE_BY_ONE) {
                fits.push(place);
                if seen(&with(line, &fits)) != seen(line) {
                    fits.pop();
                }
            }
            here = fits;
        }
        there.push_str(&with(line, &here));
    }
    (there, all)
}

/// The same places in a text that begins there.
fn from<'a>(begins: usize, places: &[Instead<'a>]) -> Vec<Instead<'a>> {
    let places = places.iter();
    places
        .map(|(at, text)| (at.start - begins..at.end - begins, *text))
        .collect()
}

/// The lines of theirs that any of these marks begins in, each with what the owner has for it.
fn lines_with(shared: &str, taken: &[Instead<'_>], marks: &[usize]) -> Vec<(String, String)> {
    let mut lines = Vec::new();
    let (mut begins, mut rest) = (0, taken);
    for line in shared.split_inclusive('\n') {
        let ends = begins + line.len();
        let (here, later) = rest.split_at(rest.partition_point(|(at, _)| at.start < ends));
        if here
            .iter()
            .any(|(at, _)| marks.binary_search(&at.start).is_ok())
        {
            let whole = |line: &str| line.trim_end_matches('\n').to_owned();
            lines.push((whole(line), whole(&with(line, &from(begins, here)))));
        }
        (begins, rest) = (ends, later);
    }
    lines
}

/// Puts lines back that others moved elsewhere as they were. The second answer tells whether
/// every one of them was found.
fn moved(text: String, lines: &[(String, String)]) -> (String, bool) {
    if lines.is_empty() {
        return (text, true);
    }
    let mut known: HashMap<&str, Vec<&str>> = HashMap::new();
    for (theirs, own) in lines.iter().rev() {
        known.entry(theirs).or_default().push(own);
    }
    let mut found = 0;
    let there = text.split('\n').map(|line| {
        let own = known.get_mut(line).and_then(Vec::pop);
        found += usize::from(own.is_some());
        own.unwrap_or(line)
    });
    let there = there.collect::<Vec<_>>().join("\n");
    (there, found == lines.len())
}

/// Where a mark stands now, if it still does.
fn place(still: &[merge::Pair], mark: &Range<usize>) -> Option<Range<usize>> {
    let after = still.partition_point(|(was, _)| was.start <= mark.start);
    let (was, now) = still.get(after.checked_sub(1)?)?;
    let begins = now.start + (mark.start - was.start);
    (mark.end <= was.end).then(|| begins..begins + mark.len())
}

/// The text with something else at these places, which are in order.
fn with(text: &str, places: &[Instead<'_>]) -> String {
    let mut there = String::with_capacity(text.len());
    let mut done = 0;
    for (at, instead) in places {
        there.push_str(&text[done..at.start]);
        there.push_str(instead);
        done = at.end;
    }
    there.push_str(&text[done..]);
    there
}

/// Something that was taken out of a text.
struct Taken {
    /// Where its mark stands.
    mark: Range<usize>,
    /// Where it stood.
    own: Range<usize>,
}

/// What was taken out at each mark, in order. `None`: the one is not the other with something
/// taken out.
fn originals(own: &str, shared: &str) -> Option<Vec<Taken>> {
    let marks: Vec<Range<usize>> = MARK
        .as_ref()?
        .find_iter(shared)
        .map(|it| it.range())
        .collect();
    let mut at = marks.first().map_or(shared.len(), |mark| mark.start);
    own.strip_prefix(&shared[..at])?;
    let mut found = Vec::with_capacity(marks.len());
    for (nth, mark) in marks.iter().enumerate() {
        let until = marks.get(nth + 1).map_or(shared.len(), |next| next.start);
        let (rest, after) = (&own[at..], &shared[mark.end..until]);
        let last = nth + 1 == marks.len();
        let end = if last {
            rest.len()
                .checked_sub(after.len())
                .filter(|end| rest.get(*end..) == Some(after))
        } else {
            // What follows it may stand in it as well: a number has spaces of its own.
            let mut ends = rest.match_indices(after).map(|(at, _)| at).take(ENDS_MOST);
            ends.find(|end| is_taken_out(&rest[..*end], &shared[mark.clone()]))
        };
        let end = at + end?;
        found.push(Taken {
            mark: mark.clone(),
            own: at..end,
        });
        at = end + after.len();
    }
    (at == own.len()).then_some(found)
}

/// Whether this mark stands for that, now or on a Host from before this one.
fn is_taken_out(text: &str, mark: &str) -> bool {
    scrub_egress(text).scrubbed == mark || scrubbed_before(text) == mark
}

/// What stands now where each of these was taken out, for those where that is something else: a
/// Host from before this one took them out, or more of them than is taken out now.
fn not_taken_out(own: &str, shared: &str, taken: &[Taken]) -> Vec<(Range<usize>, String)> {
    let now = scrub_egress(own).scrubbed;
    let Some(still) = originals(own, &now) else {
        return Vec::new();
    };
    let right = taken.iter().filter_map(|it| {
        let first = still.partition_point(|other| other.own.end <= it.own.start);
        let mut within = Vec::new();
        for other in still[first..]
            .iter()
            .take_while(|other| other.own.start < it.own.end)
        {
            // It is taken out together with what stands around it.
            let begins = other.own.start.checked_sub(it.own.start)?;
            let ends = other.own.end - it.own.start;
            (other.own.end <= it.own.end)
                .then(|| within.push((begins..ends, &now[other.mark.clone()])))?;
        }
        let text = with(&own[it.own.clone()], &within);
        (text != shared[it.mark.clone()]).then(|| (it.mark.clone(), text))
    });
    right.collect()
}
