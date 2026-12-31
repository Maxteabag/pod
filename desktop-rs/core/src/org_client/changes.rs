//! Writing on top of an artifact of an organization, and what it was before.
//! Its server puts two changes together where they fit, and asks where they
//! do not: nothing anybody wrote is lost in between.

use serde_json::{Map, Value, json};

use crate::json::Object;

use super::failure::OrgFailure;
use super::http::encode_segment;
use super::parse::{number, parse_artifact_detail, string_vec};
use super::{OrgApiBuilder, OrgApiRequest, OrgArtifactDetail};

/// A change of an artifact. What is not named stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtifactEdit {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    /// The version it was made from.
    pub expected: u64,
}

impl ArtifactEdit {
    pub fn on(expected: u64) -> Self {
        Self { expected, ..Default::default() }
    }
}

/// What became of a change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditOutcome {
    pub detail: OrgArtifactDetail,
    /// The versions it was put together from, where somebody else had changed
    /// it meanwhile.
    pub merged_from: Vec<u64>,
    /// The version whose file it took the place of. It is in the history.
    pub replaced: Option<u64>,
}

pub fn parse_edit_outcome(answer: &Object) -> EditOutcome {
    let merged_from = answer.get("merged_from").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64);
    EditOutcome {
        detail: parse_artifact_detail(answer),
        merged_from: merged_from.collect(),
        replaced: Some(number(answer, "replaced_revision")).filter(|replaced| *replaced > 0),
    }
}

/// Somebody else was first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditConflict {
    /// The version there is now.
    pub current: u64,
    /// What both changed in the same place. Empty where nobody tried to put
    /// the two together.
    pub places: Vec<String>,
}

impl OrgFailure {
    /// The version somebody else made first, if that is why it was refused.
    pub fn conflict(&self) -> Option<EditConflict> {
        let Self::Refused { body, .. } = self else { return None };
        if !self.is("revision_conflict") {
            return None;
        }
        let Ok(Value::Object(said)) = serde_json::from_str(body) else { return None };
        Some(EditConflict { current: number(&said, "current_revision"), places: string_vec(&said, "conflicts") })
    }
}

fn path(id: &str, rest: &str) -> String {
    format!("/v1/artifacts/{}{rest}", encode_segment(id))
}

impl OrgApiBuilder {
    pub fn change_artifact(&self, id: &str, edit: &ArtifactEdit) -> OrgApiRequest {
        let mut body = Map::new();
        for (field, value) in [("title", &edit.title), ("summary", &edit.summary), ("content", &edit.content)] {
            if let Some(value) = value {
                body.insert(field.into(), json!(value));
            }
        }
        body.insert("expected_revision".into(), json!(edit.expected));
        body.insert("on_conflict".into(), json!("merge"));
        self.send("PUT", &path(id, ""), Some(Value::Object(body)))
    }

    /// The versions older than `before`, or the newest ones, and at most
    /// `limit` of them. 0 asks for all.
    pub fn artifact_versions(&self, id: &str, before: Option<u64>, limit: u32) -> OrgApiRequest {
        let before = before.map(|before| before.to_string()).unwrap_or_default();
        let limit = if limit == 0 { String::new() } else { limit.to_string() };
        self.get(self.endpoint_with_query(&path(id, "/revisions"), &[("before", before), ("limit", limit)]))
    }

    /// The whole artifact as it was then.
    pub fn artifact_version(&self, id: &str, version: u64) -> OrgApiRequest {
        self.send("GET", &path(id, &format!("/revisions/{version}")), None)
    }

    /// Makes an earlier version the next one. `expected`: the one that counts
    /// now, as far as this computer knows.
    pub fn restore_artifact(&self, id: &str, version: u64, expected: u64) -> OrgApiRequest {
        self.send("POST", &path(id, "/restore"), Some(json!({"revision": version, "expected_revision": expected})))
    }

    /// For its owner alone, and for good.
    pub fn delete_artifact(&self, id: &str) -> OrgApiRequest {
        self.send("DELETE", &path(id, ""), None)
    }
}
