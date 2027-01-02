//! Which placements still belong to the current catalog, and how many artifacts they represent.

use super::{
    Arc, Artifact, BTreeMap, BTreeSet, Catalog, Member, Reader, Tree, artifact_is_listed,
    artifacts, may_read,
};

#[derive(Default)]
pub(super) struct Counts {
    pub(super) direct: BTreeMap<String, (usize, i64)>,
    pub(super) branch: BTreeMap<String, usize>,
}

pub(in crate::library) fn still_here(libraries: &Catalog, id: &str, created: i64) -> bool {
    libraries
        .get(id)
        .is_some_and(|stored| stored.row.created_at == created)
}

pub(in crate::library) fn visible_placements<'a>(
    mut art: std::borrow::Cow<'a, Artifact>,
    libraries: &Catalog,
) -> std::borrow::Cow<'a, Artifact> {
    if art
        .memberships
        .extras()
        .iter()
        .any(|(id, at)| !still_here(libraries, id, *at))
    {
        art.to_mut()
            .memberships
            .retain(|id, at| still_here(libraries, id, at));
    }
    art
}

pub(super) fn counts<'a>(
    members: impl Iterator<Item = &'a Arc<Member>>,
    reader: &Reader,
    tree: &Tree<'_>,
    libraries: &Catalog,
    all: bool,
) -> Counts {
    let mut counts = Counts::default();
    for member in members {
        if !may_read(reader, &member.record) {
            continue;
        }
        let view = member.agent.view();
        let active = member.record.archived_at_ms.is_none() && !member.record.is_janitor;
        for artifact in view
            .books
            .artifacts
            .artifacts()
            .filter(|a| artifact_is_listed(a) && a.kind != artifacts::STORY)
        {
            // The owner's inbox archive does not take an artifact out of the library.
            // A dormant maker's own shelf is hidden, but its custom placements still count.
            let primary =
                (active || artifact.in_custom_library()).then(|| artifact.effective_library_id());
            let extras = artifact
                .memberships
                .extras()
                .iter()
                .filter(|(id, at)| all && still_here(libraries, id, **at))
                .map(|(id, _)| id.clone());
            let mut branches = BTreeSet::new();
            for id in primary.into_iter().chain(extras) {
                if all {
                    let mut next = Some(id.as_str());
                    while let Some(here) = next {
                        if !branches.insert(here.to_owned()) {
                            break;
                        }
                        next = tree.visible_parent(here);
                    }
                }
                let (count, latest) = counts.direct.entry(id).or_insert((0, artifact.updated_at));
                *count += 1;
                *latest = (*latest).max(artifact.updated_at);
            }
            // When a file is in two children, count their common parent only once.
            for id in branches {
                *counts.branch.entry(id).or_default() += 1;
            }
        }
    }
    counts
}
