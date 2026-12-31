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
    if let Some(text) = of_three(&base.text, &one.text, &other.text) {
        return Some(text.clone());
    }
    let (Some(was), Some(a), Some(b)) = (&base.text, &one.text, &other.text) else {
        return None;
    };
    let text = merge::lines(was, a, b)?;
    // Line by line a page can come apart: one closes a box the other has moved.
    let whole = one.text_type() != super::HTML
        || html::nests(&text)
        || !(html::nests(a) && html::nests(b));
    whole.then_some(Some(text))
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
