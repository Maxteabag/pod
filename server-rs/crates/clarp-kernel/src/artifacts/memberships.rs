//! An artifact owns its other placements. They follow the same append and replay as the
//! primary, without an extra copy, a second identity or a change to the content clock.

use super::*;
use serde_json::json;

/// The primary stays in library_id for readers of older logs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memberships {
    // A prior Host could delete and recreate a library without knowing about this edge.
    // Its creation time distinguishes the new library even when the ID was reused.
    extra: BTreeMap<String, i64>,
    generation: u64,
}

impl Memberships {
    pub(super) fn initial(&self) -> bool {
        self.generation == 0 && self.extra.is_empty()
    }

    pub fn extras(&self) -> &BTreeMap<String, i64> {
        &self.extra
    }

    /// For the read projection only. The underlying record keeps its revision until a write.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, i64) -> bool) {
        self.extra.retain(|id, created| keep(id, *created));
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
    Set {
        primary: String,
        extra: BTreeMap<String, i64>,
    },
    DeleteLibrary {
        id: String,
        home: String,
    },
}

impl Artifact {
    pub fn library_ids(&self) -> Vec<String> {
        std::iter::once(self.effective_library_id())
            .chain(self.memberships.extra.keys().cloned())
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
            Placement::Set { primary, extra } => {
                if *primary == self.effective_library_id() && *extra == self.memberships.extra {
                    return false;
                }
                self.library_id.clone_from(primary);
                self.memberships.extra.clone_from(extra);
                true
            }
            Placement::DeleteLibrary { id, home } if *id == self.effective_library_id() => {
                return self.set_primary(home);
            }
            Placement::DeleteLibrary { id, .. } => self.memberships.extra.remove(id).is_some(),
        };
        if changed {
            self.memberships.generation += 1;
        }
        changed
    }
}
