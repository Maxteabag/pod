//! Which entry of a list became which, after somebody changed the list.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::canonical;
use crate::merge;

/// In a list that was changed throughout, it is not looked for which entry became which: past so
/// many pairs to compare, those at the same place belong together.
const PAIRS_MOST: usize = 40_000;

/// Which entry of `before` each entry of `after` was, where it was one.
pub(super) fn came_from(before: &[Value], after: &[Value]) -> Vec<Option<usize>> {
    let mut known: HashMap<String, u32> = HashMap::new();
    let mut numbered = |several: &[Value]| -> Vec<u32> {
        let mut numbers = Vec::with_capacity(several.len());
        for value in several {
            let next = u32::try_from(known.len()).unwrap_or(u32::MAX);
            numbers.push(*known.entry(canonical(value)).or_insert(next));
        }
        numbers
    };
    let (old, new) = (numbered(before), numbered(after));
    let mut from: Vec<Option<usize>> = vec![None; after.len()];
    let mut left: Vec<bool> = vec![true; before.len()];
    // What stayed in its order, and what stayed as it was and went elsewhere.
    let kept = merge::kept(&old, &new).unwrap_or_default();
    for (was, at) in kept.into_iter().enumerate() {
        if let Some(at) = at {
            from[at] = Some(was);
            left[was] = false;
        }
    }
    let mut again: HashMap<u32, Vec<usize>> = HashMap::new();
    for was in (0..before.len()).rev().filter(|was| left[*was]) {
        again.entry(old[was]).or_default().push(was);
    }
    for at in 0..after.len() {
        if from[at].is_none()
            && let Some(was) = again.get_mut(&new[at]).and_then(Vec::pop)
        {
            from[at] = Some(was);
            left[was] = false;
        }
    }
    changed(before, after, &mut from, &left);
    from
}

/// For the entries that are not there as they were: the one most like it.
fn changed(before: &[Value], after: &[Value], from: &mut [Option<usize>], left: &[bool]) {
    let was: Vec<usize> = (0..before.len()).filter(|at| left[*at]).collect();
    let open: Vec<usize> = (0..after.len()).filter(|at| from[*at].is_none()).collect();
    if was.len().saturating_mul(open.len()) > PAIRS_MOST {
        for at in open {
            if left.get(at) == Some(&true) {
                from[at] = Some(at);
            }
        }
        return;
    }
    let mut pairs = Vec::new();
    for was in &was {
        for at in &open {
            let same = in_common(&before[*was], &after[*at]);
            if same > 0 {
                pairs.push((same, was.abs_diff(*at), *was, *at));
            }
        }
    }
    pairs.sort_by_key(|(same, apart, was, at)| (usize::MAX - same, *apart, *was, *at));
    let mut taken = HashSet::new();
    for (_, _, was, at) in pairs {
        if from[at].is_none() && taken.insert(was) {
            from[at] = Some(was);
        }
    }
}

/// How much of two values is the same, in words.
fn in_common(one: &Value, other: &Value) -> usize {
    if one == other {
        return size(one);
    }
    match (one, other) {
        (Value::Object(one), Value::Object(other)) => {
            let both = one
                .iter()
                .filter_map(|(name, one)| Some((one, other.get(name)?)));
            both.map(|(one, other)| in_common(one, other)).sum()
        }
        (Value::Array(one), Value::Array(other)) => {
            let both = one.iter().zip(other);
            both.map(|(one, other)| in_common(one, other)).sum()
        }
        (Value::String(one), Value::String(other)) => {
            let known: HashSet<&str> = one.split_whitespace().collect();
            other
                .split_whitespace()
                .filter(|word| known.contains(word))
                .count()
        }
        _ => 0,
    }
}

fn size(value: &Value) -> usize {
    match value {
        Value::Object(fields) => fields.values().map(size).sum(),
        Value::Array(several) => several.iter().map(size).sum(),
        Value::String(text) => text.split_whitespace().count().max(1),
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::came_from;

    #[test]
    fn an_entry_is_known_again_where_it_went_and_after_it_was_changed() {
        let list = |value: serde_json::Value| value.as_array().cloned().unwrap_or_default();
        let before = list(json!([{ "a": "one", "n": 1 }, { "a": "two", "n": 1 }, "last words"]));
        let after =
            list(json!(["new", "the last words", { "a": "two", "n": 1 }, { "a": "one", "n": 2 }]));
        assert_eq!(
            came_from(&before, &after),
            [None, Some(2), Some(1), Some(0)]
        );
        assert_eq!(came_from(&before, &before), [Some(0), Some(1), Some(2)]);
        assert_eq!(came_from(&[], &before), [None, None, None]);
        // The same several times over is told apart by its place.
        let same = list(json!([1, 1, 1]));
        assert_eq!(came_from(&same, &same[..2]), [Some(0), Some(1)]);
    }

    #[test]
    fn a_long_list_that_was_changed_throughout_goes_by_place() {
        let list =
            |much: &str| -> Vec<_> { (0..900).map(|at| json!(format!("{much} {at}"))).collect() };
        let from = came_from(&list("a"), &list("b"));
        assert!(from.iter().enumerate().all(|(at, was)| *was == Some(at)));
    }
}
