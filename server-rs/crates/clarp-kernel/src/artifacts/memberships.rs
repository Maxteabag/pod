//! An artifact owns its other placements. They follow the same append and replay as the
//! primary, without an extra copy, a second identity or a change to the content clock.

use super::*;
use serde_json::json;

/// The primary stays in library_id for readers of older logs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memberships {
    extra: BTreeSet<String>,
    generation: u64,
}

impl Memberships {
    pub(super) fn initial(&self) -> bool {
        self.generation == 0 && self.extra.is_empty()
    }

    pub fn extras(&self) -> &BTreeSet<String> {
        &self.extra
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn revision(&self) -> String {
        format!("m{}", self.generation)
    }
}

/// The Host checks destinations against its catalog before sending an edit to the maker.
#[derive(Clone, Debug, PartialEq)]
pub enum Placement {
    Add(String),
    Remove(String),
    Move(String),
    DeleteLibrary { id: String, home: String },
}

impl Artifact {
    pub fn library_ids(&self) -> Vec<String> {
        std::iter::once(self.effective_library_id())
            .chain(self.memberships.extra.iter().cloned())
            .collect()
    }

    pub fn show_memberships(&self, row: &mut Value) {
        row["library_ids"] = json!(self.library_ids());
        row["library_revision"] = json!(self.memberships.revision());
    }

    /// A publication can also name a new primary. Promotion consumes the extra placement.
    pub(super) fn set_primary(&mut self, id: &str) -> bool {
        if id == self.effective_library_id() {
            return false;
        }
        self.memberships.extra.remove(id);
        self.library_id = id.to_owned();
        self.memberships.generation += 1;
        true
    }

    pub fn place_in(&mut self, change: &Placement) -> bool {
        let changed = match change {
            Placement::Move(id) => return self.set_primary(id),
            Placement::Add(id) => {
                *id != self.effective_library_id() && self.memberships.extra.insert(id.clone())
            }
            Placement::DeleteLibrary { id, home } if *id == self.effective_library_id() => {
                return self.set_primary(home);
            }
            Placement::Remove(id) | Placement::DeleteLibrary { id, .. } => {
                self.memberships.extra.remove(id)
            }
        };
        if changed {
            self.memberships.generation += 1;
        }
        changed
    }
}
