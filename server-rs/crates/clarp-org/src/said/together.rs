//! Two versions of an artifact that were made from the same one, made into one.

use serde_json::{Map, Value};

use super::{Said, html};
use crate::merge;

impl Said {
    /// Puts together what two made of the same. Where both changed the same, each in its own
    /// way, that is not to be decided here: `Err` names what it is about.
    ///
    /// A title, a summary and a label are one thing each, a text goes by its lines, and the
    /// fields go one by one. Where the fields name files they are one whole, for chapters belong
    /// to their recording: there `one` stands, which is the version that is given now.
    pub fn merged(base: &Self, one: &Self, other: &Self) -> Result<Self, Vec<&'static str>> {
        if base.kind != one.kind || base.kind != other.kind {
            return Self::either(base, one, other);
        }
        let mut apart = Vec::new();
        let title = of_three(&base.title, &one.title, &other.title);
        let summary = of_three(&base.summary, &one.summary, &other.summary);
        let label = of_three(
            &base.version_label,
            &one.version_label,
            &other.version_label,
        );
        let text = texts(base, one, other);
        let files = [base, one, other].iter().any(|said| said.holds_files());
        let payload = match of_three(&base.payload, &one.payload, &other.payload) {
            Some(payload) => Some(payload.clone()),
            None if files => Some(one.payload.clone()),
            None => fields(&base.payload, &one.payload, &other.payload),
        };
        for (name, there) in [
            ("title", title.is_some()),
            ("summary", summary.is_some()),
            ("version_label", label.is_some()),
            ("content", text.is_some()),
            ("payload", payload.is_some()),
        ] {
            if !there {
                apart.push(name);
            }
        }
        match (title, summary, label, text, payload) {
            (Some(title), Some(summary), Some(label), Some(text), Some(payload)) => Ok(Self {
                kind: one.kind.clone(),
                title: title.clone(),
                summary: summary.clone(),
                version_label: label.clone(),
                text,
                payload,
            }),
            _ => Err(apart),
        }
    }

    /// What was changed from `was` to `now`, done to `own`, which is another version of the same.
    /// Where that says something else it stays as it is, line by line in a text. The fields that
    /// name files are one whole, and stay where anything in them is another. So nothing comes into
    /// it that only stood in the other two before.
    #[must_use]
    pub fn carried(own: &Self, was: &Self, now: &Self) -> Self {
        if own.kind != was.kind || own.kind != now.kind {
            return if own == was { now.clone() } else { own.clone() };
        }
        let text = |own: &String, was: &String, now: &String| {
            of_three(was, now, own).unwrap_or(own).clone()
        };
        let files = [own, was, now].iter().any(|said| said.holds_files());
        let payload = match of_three(&was.payload, &now.payload, &own.payload) {
            Some(payload) => payload.clone(),
            None if files => own.payload.clone(),
            None => each_carried(&own.payload, &was.payload, &now.payload),
        };
        Self {
            kind: own.kind.clone(),
            title: text(&own.title, &was.title, &now.title),
            summary: text(&own.summary, &was.summary, &now.summary),
            version_label: text(&own.version_label, &was.version_label, &now.version_label),
            text: text_carried(own, was, now).unwrap_or_else(|| own.text.clone()),
            payload,
        }
    }

    /// Something of another kind is put together with nothing: only one of the two may have
    /// changed anything.
    fn either(base: &Self, one: &Self, other: &Self) -> Result<Self, Vec<&'static str>> {
        let there = of_three(base, one, other).cloned();
        there.ok_or_else(|| vec!["content"])
    }
}

/// The one of the two that is to stand, where only one of them changed anything, or both the
/// same.
fn of_three<'a, T: PartialEq>(base: &T, one: &'a T, other: &'a T) -> Option<&'a T> {
    if one == other || other == base {
        Some(one)
    } else if one == base {
        Some(other)
    } else {
        None
    }
}

/// The text of both. `Some(None)`: neither has one.
fn texts(base: &Said, one: &Said, other: &Said) -> Option<Option<String>> {
    by_line(base, one, other, merge::lines)
}

/// The same, and the lines of `own` where it says something else.
fn text_carried(own: &Said, was: &Said, now: &Said) -> Option<Option<String>> {
    by_line(was, own, now, merge::lines_over)
}

fn by_line(
    base: &Said,
    one: &Said,
    other: &Said,
    lines: fn(&str, &str, &str) -> Option<String>,
) -> Option<Option<String>> {
    if let Some(text) = of_three(&base.text, &one.text, &other.text) {
        return Some(text.clone());
    }
    let (Some(was), Some(a), Some(b)) = (&base.text, &one.text, &other.text) else {
        return None;
    };
    let text = lines(was, a, b)?;
    // Line by line a page can come apart: one closes a box the other has moved.
    let whole = one.text_type() != super::HTML
        || html::nests(&text)
        || !(html::nests(a) && html::nests(b));
    whole.then_some(Some(text))
}

/// Each field by itself, and `own` where it is another one there.
fn each_carried(
    own: &Map<String, Value>,
    was: &Map<String, Value>,
    now: &Map<String, Value>,
) -> Map<String, Value> {
    let mut there = Map::new();
    let more = now.keys().filter(|name| !own.contains_key(*name));
    for name in own.keys().chain(more) {
        let (a, b, c) = (own.get(name), was.get(name), now.get(name));
        if let Some(value) = of_three(&b, &c, &a).copied().unwrap_or(a) {
            there.insert(name.clone(), value.clone());
        }
    }
    there
}

fn fields(
    base: &Map<String, Value>,
    one: &Map<String, Value>,
    other: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    let mut there = Map::new();
    let more = other.keys().filter(|name| !one.contains_key(*name));
    for name in one.keys().chain(more) {
        let (was, a, b) = (base.get(name), one.get(name), other.get(name));
        if let Some(value) = of_three(&was, &a, &b)? {
            there.insert(name.clone(), (*value).clone());
        }
    }
    Some(there)
}
