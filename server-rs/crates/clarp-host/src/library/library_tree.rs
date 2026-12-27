//! Libraries inside libraries: which custom library stands in which, and where one may be put.

use super::libraries::{Catalog, Row, top_level};
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// The most libraries that stand in one another, the outermost included.
pub(super) const MAX_DEPTH: usize = 10;

fn bad(message: impl Into<String>) -> ApiError {
    refused(StatusCode::BAD_REQUEST, message)
}

/// The tree as it is shown. A library whose parent is not there stands at the top.
pub(super) struct Tree<'a> {
    parents: BTreeMap<&'a str, &'a str>,
    children: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> Tree<'a> {
    pub(super) fn of(libraries: &'a Catalog) -> Self {
        let mut tree = Self {
            parents: BTreeMap::new(),
            children: BTreeMap::new(),
        };
        for (id, stored) in libraries {
            let Some(parent) = stored.row.parent_library_id.as_deref() else {
                continue;
            };
            let there = libraries
                .get(parent)
                .is_some_and(|stored| stored.row.archived_at.is_none());
            // Nothing writes a circle; were one stored, it is cut open instead of followed.
            if !there || parent == id || tree.above(parent).contains(&id.as_str()) {
                continue;
            }
            tree.parents.insert(id, parent);
            if stored.row.archived_at.is_none() {
                tree.children.entry(parent).or_default().push(id);
            }
        }
        tree
    }

    pub(super) fn parent(&self, id: &str) -> Option<&'a str> {
        self.parents.get(id).copied()
    }

    /// The libraries this one stands in, the nearest first.
    fn above(&self, id: &str) -> Vec<&'a str> {
        std::iter::successors(self.parent(id), |parent| self.parent(parent)).collect()
    }

    pub(super) fn depth(&self, id: &str) -> usize {
        self.above(id).len()
    }

    pub(super) fn children(&self, id: &str) -> &[&'a str] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }

    /// Every library below this one, at any depth.
    pub(super) fn below(&self, id: &str) -> Vec<&'a str> {
        let mut found = self.children(id).to_vec();
        let mut at = 0;
        while let Some(next) = found.get(at).copied() {
            found.extend_from_slice(self.children(next));
            at += 1;
        }
        found
    }

    /// How many libraries stand in one another from this one down, itself included.
    fn height(&self, id: &str) -> usize {
        let own = self.depth(id);
        let deepest = self.below(id).into_iter().map(|below| self.depth(below));
        deepest.max().map_or(1, |deepest| deepest - own + 1)
    }
}

/// The parent a library is to have, checked: `id` is the library that is moved, if there is one
/// already. Nothing, or an empty name, is the top.
pub(super) fn placed(
    libraries: &Catalog,
    id: Option<&str>,
    parent: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let Some(parent) = parent.map(str::trim).filter(|parent| !parent.is_empty()) else {
        return Ok(None);
    };
    if top_level(parent) {
        return Err(bad(
            "an agent's library cannot hold other libraries: the parent must be a custom library",
        ));
    }
    let Some(stored) = libraries.get(parent) else {
        return Err(bad("parent library not found"));
    };
    let tree = Tree::of(libraries);
    if id.is_some_and(|id| id == parent || tree.above(parent).contains(&id)) {
        return Err(bad(
            "library cannot be nested inside itself or a sub-library",
        ));
    }
    if stored.row.archived_at.is_some() {
        return Err(bad("parent library is archived"));
    }
    if tree.depth(parent) + 1 + id.map_or(1, |id| tree.height(id)) > MAX_DEPTH {
        return Err(bad(format!(
            "libraries can be nested at most {MAX_DEPTH} deep"
        )));
    }
    Ok(Some(parent.to_owned()))
}

/// A custom library as it is answered. `counts` are the artifacts in each library that the
/// reader may see, and when the latest of them changed.
pub(super) fn shown(tree: &Tree<'_>, row: &Row, counts: &BTreeMap<String, (usize, i64)>) -> Value {
    let id = row.library_id.as_str();
    let mut row = row.clone();
    if let Some((count, latest)) = counts.get(id) {
        row.artifact_count = *count;
        row.latest_artifact_at = Some(*latest);
    }
    row.parent_library_id = tree.parent(id).map(str::to_owned);
    let below = tree.below(id);
    let held: usize = below
        .iter()
        .filter_map(|below| counts.get(*below))
        .map(|(count, _)| count)
        .sum();
    let mut shown = json!(row);
    shown["depth"] = json!(tree.depth(id));
    shown["child_library_count"] = json!(tree.children(id).len());
    shown["descendant_library_count"] = json!(below.len());
    shown["total_artifact_count"] = json!(row.artifact_count + held);
    shown
}

/// Moves the libraries directly in `id` up to where it stands itself, before it is taken away.
pub(super) fn promote_children(libraries: &mut Catalog, id: &str, now: i64) -> Vec<String> {
    let parent = Tree::of(libraries).parent(id).map(str::to_owned);
    let mut promoted = Vec::new();
    for (child, stored) in libraries.iter_mut() {
        if stored.row.parent_library_id.as_deref() == Some(id) {
            stored.row.parent_library_id.clone_from(&parent);
            stored.row.updated_at = now.max(stored.row.updated_at + 1);
            promoted.push(child.clone());
        }
    }
    promoted
}

/// The libraries below `id` in this directory.
pub(super) fn sublibraries(directory: &Directory, id: &str) -> Result<BTreeSet<String>, ApiError> {
    let libraries = libraries::catalog(directory)?;
    let below = Tree::of(&libraries).below(id);
    Ok(below.into_iter().map(str::to_owned).collect())
}
