//! A list of artifacts, which an organization gives part by part.

use std::collections::HashSet;

use crate::json::{Object, boolean};

use super::parse::{opt_string, parse_artifacts_list};
use super::OrgArtifactSummary;

/// A list while it is being read, the newest first.
#[derive(Default)]
pub struct ArtifactList {
    artifacts: Vec<OrgArtifactSummary>,
    known: HashSet<String>,
    /// Where a part ended, for all that were read.
    ends: HashSet<String>,
    goes_on: Option<String>,
}

impl ArtifactList {
    /// How many artifacts are asked for at a time, as many as an organization
    /// gives.
    pub(super) const PART: usize = 200;

    /// Takes the next part. Whether there is more after it: an older
    /// organization gives all of it at once, and says nothing of parts.
    pub fn take(&mut self, part: &Object) -> bool {
        for artifact in parse_artifacts_list(part) {
            // The list can change while it is read, and then some come twice.
            if self.known.insert(artifact.artifact_id.clone()) {
                self.artifacts.push(artifact);
            }
        }
        let next = opt_string(part, "next").filter(|_| boolean(part, "has_more"));
        // From the same place on it would be read for ever.
        self.goes_on = next.filter(|place| self.ends.insert(place.clone()));
        self.goes_on.is_some()
    }

    /// Where the next part begins. Nothing for the first one.
    pub fn goes_on(&self) -> Option<&str> {
        self.goes_on.as_deref()
    }

    pub fn artifacts(self) -> Vec<OrgArtifactSummary> {
        self.artifacts
    }
}
