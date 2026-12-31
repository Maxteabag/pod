//! What others made of a shared artifact, brought to its owner's own version of it.
//!
//! What the others have is the owner's text with marks where something was taken out. So the
//! owner's version of what they made of it is theirs, with everything back in its place wherever
//! its mark still stands. Nothing is guessed: where a mark is gone, theirs stands.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::{Said, lists, value_rewritten};
use crate::egress::{Scrub, scrub_egress};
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
}

impl Said {
    /// The owner's own version after others changed what they have of it. `own` is what the owner
    /// wrote, `shared` the same with something taken out, as the others had it, and `now` what
    /// they made of that. All three name files alike.
    ///
    /// What the others would see of the answer is `now`. `None` where that cannot be reached:
    /// then nothing of it may be used.
    pub fn followed(own: &Self, shared: &Self, now: &Self) -> Option<Followed> {
        let mut follow = Follow { gave_way: false };
        let said = Self {
            kind: now.kind.clone(),
            title: follow.text(&own.title, &shared.title, &now.title),
            summary: follow.text(&own.summary, &shared.summary, &now.summary),
            version_label: follow.text(
                &own.version_label,
                &shared.version_label,
                &now.version_label,
            ),
            text: match (&own.text, &shared.text, &now.text) {
                (Some(own), Some(shared), Some(now)) => Some(follow.text(own, shared, now)),
                (own, shared, now) => {
                    follow.gave_way |= own != shared;
                    now.clone()
                }
            },
            payload: follow.fields(&own.payload, &shared.payload, &now.payload),
        };
        let seen = |said: &Self| said.scrubbed(Scrub::Everything, &|_| false).0;
        let gave_way = follow.gave_way;
        (seen(&said) == seen(now)).then_some(Followed { said, gave_way })
    }
}

struct Follow {
    gave_way: bool,
}

impl Follow {
    fn text(&mut self, own: &str, shared: &str, now: &str) -> String {
        if own == shared {
            return now.to_owned();
        }
        let Some(taken) = originals(own, shared) else {
            self.gave_way = true;
            return now.to_owned();
        };
        let still = merge::still_there(shared, now);
        let (mut back, mut gone) = (Vec::new(), Vec::new());
        for (mark, original) in &taken {
            match place(&still, mark) {
                Some(at) => back.push((at, *original)),
                None => gone.push(mark.start),
            }
        }
        let (there, fits) = put_back(now, &back);
        let (there, found) = moved(there, &lines_with(shared, &taken, &gone));
        self.gave_way |= !fits || !found;
        there
    }

    fn value(&mut self, own: &Value, shared: &Value, now: &Value) -> Value {
        if own == shared {
            return now.clone();
        }
        if now == shared {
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
            let known = names.get(name).and_then(|own_name| {
                let (own, shared) = (own.get(*own_name)?, shared.get(name)?);
                Some((*own_name, own, shared))
            });
            match known {
                Some((own_name, own, shared)) => {
                    there.insert(own_name.to_owned(), self.value(own, shared, now));
                }
                None => {
                    there.insert(name.clone(), now.clone());
                }
            }
        }
        for (name, own_name) in &names {
            let lost = !now.contains_key(name) && own.get(*own_name) != shared.get(name);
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

/// What the others call each field, with what the owner calls it. A name may have had something
/// taken out as well.
fn names_there<'a>(
    own: &'a Map<String, Value>,
    shared: &Map<String, Value>,
) -> BTreeMap<String, &'a str> {
    let emptied = own.keys().map(|name| (name.clone(), Value::Null));
    let emptied = Value::Object(emptied.collect());
    let there = value_rewritten(&emptied, &mut |name| scrub_egress(name).scrubbed);
    let there = there
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.keys().cloned());
    let mut names: BTreeMap<String, &str> = BTreeMap::new();
    for (name, there) in own.keys().zip(there) {
        let there = if shared.contains_key(name) {
            name.clone()
        } else {
            there
        };
        names.entry(there).or_insert(name);
    }
    names
}

/// Something in the place of these bytes.
type Instead<'a> = (Range<usize>, &'a str);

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

/// What the owner wrote where the others have a mark, for each mark. `None`: the one is not the
/// other with something taken out.
fn originals<'a>(own: &'a str, shared: &str) -> Option<Vec<Instead<'a>>> {
    let marks: Vec<Range<usize>> = MARK
        .as_ref()?
        .find_iter(shared)
        .map(|it| it.range())
        .collect();
    let first = marks.first().map_or(shared.len(), |mark| mark.start);
    let mut rest = own.strip_prefix(&shared[..first])?;
    let mut found = Vec::with_capacity(marks.len());
    for (nth, mark) in marks.iter().enumerate() {
        let until = marks.get(nth + 1).map_or(shared.len(), |next| next.start);
        let after = &shared[mark.end..until];
        let last = nth + 1 == marks.len();
        let end = if last {
            rest.len()
                .checked_sub(after.len())
                .filter(|end| rest.get(*end..) == Some(after))
        } else {
            // What follows it may stand in it as well: a number has spaces of its own.
            let mut ends = rest.match_indices(after).map(|(at, _)| at).take(ENDS_MOST);
            ends.find(|end| scrub_egress(&rest[..*end]).scrubbed == shared[mark.clone()])
        };
        let end = end?;
        found.push((mark.clone(), &rest[..end]));
        rest = &rest[end + after.len()..];
    }
    rest.is_empty().then_some(found)
}
