//! What comes back from an organization, read as what it was before it went there.

use std::collections::{HashMap, VecDeque};

use serde_json::{Map, Value};

use super::{Incoming, Said};

impl Said {
    /// What names its files as the organization does, as it is written on the computer `own` was
    /// written on; `there` is `own` by the names of the organization. A line that stands as it
    /// stood there is as its owner wrote it, letter by letter: a file can be named in more than
    /// one way. Every other line is as `write` has it, with its files by the names they have here.
    #[must_use]
    pub fn written_as(
        &self,
        own: &Self,
        there: &Self,
        write: &mut dyn FnMut(&str) -> String,
    ) -> Self {
        let lines = |said: &Self| {
            let mut lines = Vec::new();
            said.each_text(&mut |text| lines.extend(text.split('\n').map(str::to_owned)));
            lines
        };
        let (own, there) = (lines(own), lines(there));
        let mut known: HashMap<&str, VecDeque<&str>> = HashMap::new();
        // Naming a file in another way begins no line and ends none.
        for (own, there) in own.iter().zip(&there).filter(|(own, there)| own != there) {
            known.entry(there).or_default().push_back(own);
        }
        self.rewritten(&mut |text| {
            let lines = text.split('\n').map(|line| match known.get_mut(line) {
                // The last one stands for all that come after it.
                Some(own) if own.len() > 1 => own.pop_front().unwrap_or(line).to_owned(),
                Some(own) => own.front().copied().unwrap_or(line).to_owned(),
                None => write(line),
            });
            lines.collect::<Vec<_>>().join("\n")
        })
    }

    /// Whether this is what a server has as `there`, as far as one tells that keeps no kind and no
    /// fields.
    pub fn is_told_by(&self, there: &Value) -> bool {
        same(
            &self.to_wire(),
            there,
            &["content_type", "content", "media_id"],
        )
    }

    /// Reads an artifact as a server answers with it that keeps no kind and no fields of one, or
    /// one that a Host published before there were any. `before` is what was sent to it, or read
    /// from it, last: what is not told is as it was there. Where a kind is told it is read as it
    /// says.
    pub fn read_over(before: &Self, there: &Value) -> Option<Incoming> {
        let mut incoming = Self::from_wire(there)?;
        if there["artifact_kind"]
            .as_str()
            .is_some_and(|kind| !kind.is_empty())
        {
            return Some(incoming);
        }
        let was = before.to_wire();
        let same = |names: &[&str]| same(&was, there, names);
        let of_before =
            same(&["content_type"]) && (before.is_text() || same(&["content", "media_id"]));
        if !of_before {
            return Some(incoming);
        }
        // The file it was it still is, and no text, also where that file is one.
        if before.text.is_none() && same(&["media_id"]) {
            incoming.text_in = None;
        }
        let now = &incoming.said;
        incoming.said = Self {
            title: now.title.clone(),
            summary: now.summary.clone(),
            text: if before.is_text() {
                now.text.clone()
            } else {
                before.text.clone()
            },
            ..before.clone()
        };
        Some(incoming)
    }
}

/// Whether these fields say the same in both. One that is left out says nothing.
fn same(was: &Map<String, Value>, there: &Value, names: &[&str]) -> bool {
    let says = |value: Option<&Value>| {
        let text = value.and_then(Value::as_str);
        text.unwrap_or_default().to_owned()
    };
    names
        .iter()
        .all(|name| says(was.get(*name)) == says(there.get(*name)))
}
