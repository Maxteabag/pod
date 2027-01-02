//! The artifacts of several agents together, as whoever asks for them is shown them.

use std::borrow::Cow;

use serde_json::Value;

use super::shared::Side;
use super::{Artifact, ArtifactBook, Listing, Maker, clip};
use crate::goals::GoalBook;

/// An agent's artifacts with what is needed to show them: who the agent is, and its plans.
#[derive(Clone, Copy)]
pub struct Shelf<'a> {
    pub maker: Maker<'a>,
    pub artifacts: &'a ArtifactBook,
    pub goals: &'a GoalBook,
}

/// One artifact by its id, among the artifacts of several agents, as it is shown.
pub fn get(shelves: &[Shelf<'_>], artifact_id: &str, now: i64) -> Option<Value> {
    shelves.iter().find_map(|shelf| {
        let artifact = shelf.artifacts.get(artifact_id)?;
        let mut row = artifact.public(shelf.maker.persona, shelf.goals, now);
        if let Some(submission) = artifact.latest_html_submission() {
            row["latest_submission"] = submission.receipt(artifact_id);
        }
        Some(row)
    })
}

/// The library: the artifacts of several agents that fit, newest first, one page of them. `side`:
/// for whom they are read.
pub fn list(shelves: &[Shelf<'_>], side: Side, listing: &Listing, now: i64) -> Vec<Value> {
    let needle = clip(&listing.search.to_lowercase(), 200);
    let fits = |artifact: &Cow<'_, Artifact>| {
        artifact.listed()
            && (listing.session.is_empty() || artifact.session == listing.session)
            && (listing.agent_id.is_empty() || artifact.agent_id == listing.agent_id)
            && listing.of_kind(artifact)
            && (needle.is_empty()
                || artifact.title.to_lowercase().contains(&needle)
                || artifact.summary.to_lowercase().contains(&needle))
            && listing
                .created_from
                .is_none_or(|from| artifact.created_at >= from)
            && listing.created_to.is_none_or(|to| artifact.created_at < to)
            && listing.in_library(artifact)
    };
    let mut found: Vec<(&Shelf<'_>, Cow<'_, Artifact>)> = shelves
        .iter()
        .flat_map(|shelf| {
            let all = shelf.artifacts.artifacts();
            let read = all.map(move |artifact| artifact.for_side(side));
            read.filter(fits).map(move |artifact| (shelf, artifact))
        })
        .collect();
    let time = |artifact: &Artifact| {
        if listing.by_creation {
            artifact.created_at
        } else {
            artifact.updated_at
        }
    };
    found.sort_by(|(_, left), (_, right)| {
        time(right)
            .cmp(&time(left))
            .then_with(|| right.artifact_id.cmp(&left.artifact_id))
    });
    let limit = usize::try_from(listing.limit.clamp(1, 500)).unwrap_or(1);
    let offset = usize::try_from(listing.offset.max(0)).unwrap_or(0);
    found
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(shelf, artifact)| {
            let mut row = artifact.public(shelf.maker.persona, shelf.goals, now);
            if listing.memberships {
                artifact.show_memberships(&mut row);
            }
            row
        })
        .collect()
}

/// The artifacts their owner pinned, the one pinned last first.
pub fn list_pinned(shelves: &[Shelf<'_>], limit: i64, now: i64) -> Vec<Value> {
    let mut found: Vec<(&Shelf<'_>, &Artifact, i64)> = shelves
        .iter()
        .flat_map(|shelf| {
            shelf.artifacts.artifacts().filter_map(move |artifact| {
                let pinned_at = artifact.pinned_at.filter(|_| artifact.listed())?;
                Some((shelf, artifact, pinned_at))
            })
        })
        .collect();
    found.sort_by_key(|(_, artifact, pinned_at)| {
        std::cmp::Reverse((*pinned_at, artifact.artifact_id.clone()))
    });
    found
        .into_iter()
        .take(usize::try_from(limit.clamp(1, 500)).unwrap_or(1))
        .map(|(shelf, artifact, _)| artifact.public(shelf.maker.persona, shelf.goals, now))
        .collect()
}
