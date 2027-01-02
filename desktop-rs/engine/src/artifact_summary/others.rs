//! Who had a part in what a page of one's own says. Its Host shows its owner
//! what others in an organization made of it too, also once it is shared no
//! more, and says of each version whether they had a part in it. The row says
//! no more than which version it is of. So a later version is read as what it
//! is, and that it is somebody else's is kept beside its text, never in the
//! row, where the page could say it of itself.

use std::collections::HashMap;

use clarp_core::artifact_summary as summary;
use clarp_core::json::Object;
use clarp_core::text::opens_as_page;
use clarp_core::versions::later_version;
use serde_json::Value;

use super::{Kind, Request, Way, id_of};
use crate::{Change, Engine};

/// Of an artifact: the version that was asked about, and whether others had a
/// part in it. None where the question did not get through.
pub(super) type Said = HashMap<String, (u64, Option<bool>)>;

/// Nobody else had a part in a first version. Of a later one this says nothing.
pub(super) fn of_row(row: &Value) -> Option<bool> {
    later_version(row).is_none().then_some(false)
}

/// What the answer about one version says. It names others where they had a
/// part in it, and only there.
pub(crate) fn of_version(answer: &Object) -> bool {
    answer.get("revision").is_some_and(|version| version["others"] == true)
}

impl Engine {
    /// Whether somebody else may have written what this artifact of this Host
    /// says: a later version, unless its Host has said that nobody else did.
    pub fn may_be_by_others(&self, row: &Value) -> bool {
        let Some(number) = later_version(row) else { return false };
        let s = &self.artifact_summary;
        let others = match summary::content_marker(row) {
            Some(marker) => {
                let key = summary::content_key(&s.scope, id_of(row), marker.updated_at, &marker.version);
                s.cache.peek(&key).and_then(|entry| entry.others)
            }
            None => s.said.get(id_of(row)).filter(|(of, _)| *of == number).and_then(|(_, others)| *others),
        };
        others != Some(false)
    }

    /// Whether this page, which its row holds whole, is to be asked about
    /// before it is opened (`need_artifact`). Once it was, it opens whatever
    /// came of it: shut in, where nobody can say who wrote it.
    pub fn waits_for_writer(&self, row: &Value) -> bool {
        let s = &self.artifact_summary;
        let asked = |number| s.said.get(id_of(row)).is_some_and(|(of, _)| *of == number);
        s.ready && summary::content_marker(row).is_none()
            && later_version(row).is_some_and(|number| !asked(number)) && opens_as_page(row)
    }

    /// What this Host's lists say of an artifact, in the order in which one is
    /// looked up to be opened.
    pub(super) fn local_row(&self, id: &str) -> Option<&Value> {
        let mut lists = self.updates.artifacts().iter().chain(self.library_rows());
        lists.find(|row| id_of(row) == id).or_else(|| self.local_publication_artifact(id))
    }

    fn ask_for_writer(&mut self, id: &str) {
        let row = self.local_row(id).filter(|row| self.waits_for_writer(row));
        let Some(number) = row.and_then(later_version) else { return };
        let key = format!("{}|{id}|writer|{number}", self.artifact_summary.scope);
        if self.artifact_summary.in_flight.contains_key(&key) {
            return;
        }
        self.send_hydration(Request {
            artifact_id: id.to_owned(), key, kind: Kind::Writer, way: Way::Version(number),
            updated_at: 0, version: Value::Null, sha256: None, digest: None,
        });
        self.changes.push(Change::Updates);
    }

    /// A view wants it. What did not get through before is asked once more.
    pub(super) fn ask_again_for_writer(&mut self, id: &str) {
        let said = &mut self.artifact_summary.said;
        if said.get(id).is_some_and(|(_, others)| others.is_none()) {
            said.remove(id);
        }
        self.ask_for_writer(id);
    }

    /// A list arrived, and what is open can be a later version now.
    pub(crate) fn ask_for_writers(&mut self) {
        let s = &self.artifact_summary;
        let open: Vec<String> = s.wanted.iter().chain(&s.in_view).cloned().collect();
        for id in open {
            self.ask_for_writer(&id);
        }
    }

    pub(super) fn heard_of_writer(&mut self, asked: &Request, others: Option<bool>) -> bool {
        if let Way::Version(number) = asked.way {
            self.artifact_summary.said.insert(asked.artifact_id.clone(), (number, others));
        }
        self.changes.push(Change::Updates);
        true
    }

    /// An item was read, and with it who had a part in it.
    pub(crate) fn note_writer(&mut self, item: &Value, others: Option<bool>) {
        if let Some((number, others)) = later_version(item).zip(others) {
            self.artifact_summary.said.insert(id_of(item).to_owned(), (number, Some(others)));
        }
    }

    /// The version of a page that is open, just read whole because it changed.
    /// What stands there stays until it is known who wrote this one.
    pub(crate) fn version_to_ask_about(&self, item: &Value) -> Option<u64> {
        let (s, id) = (&self.artifact_summary, id_of(item));
        let open = s.wanted.contains(id) || s.in_view.as_deref() == Some(id);
        later_version(item).filter(|_| open && (self.puts_aside(item) || self.waits_for_writer(item)))
    }
}
