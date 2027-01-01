//! What an agent's artifacts were, as it is read: listed, opened one by one, and compared.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use clarp_artifacts::model::AUDIO_SECTIONS;
use clarp_artifacts::native_ui;
use serde_json::{Map, Value, json};

use super::super::shared::{Says, Side};
use super::super::{Artifact, ArtifactBook, Refused, chapters, forbid, refuse, reports};
use super::{
    Author, Blob, Change, History, One, Page, Past, REVISION_NOT_FOUND, Revision, RevisionRecord,
    Wanted, files_named, keeps_history, of_older, refusal, written,
};
use crate::media::MediaBook;

/// The payload of an earlier revision as it may be shown, by the rules the artifact itself is
/// shown by: no chapters that play what is not the agent's, and no local program of a layout.
pub fn shown_payload(
    kind: &str,
    mut payload: Map<String, Value>,
    published: &MediaBook,
) -> Map<String, Value> {
    if kind == "audio" && !chapters::hold(kind, &payload, &|id| published.get(id).is_some()) {
        payload.remove("chapters");
        payload.remove(AUDIO_SECTIONS);
    }
    if kind != native_ui::KIND {
        return payload;
    }
    let mut shown = Value::Object(payload);
    native_ui::redact(&mut shown);
    match shown {
        Value::Object(payload) => payload,
        _ => Map::new(),
    }
}

impl ArtifactBook {
    /// The revisions that are rows of the log, the oldest first.
    pub fn rows(&self, artifact_id: &str) -> &[Revision] {
        self.histories
            .get(artifact_id)
            .map_or(&[], |rows| rows.as_slice())
    }

    /// The revisions that are rows of the log, as they are kept there.
    pub fn records(&self) -> impl Iterator<Item = RevisionRecord> {
        self.histories.iter().flat_map(|(artifact_id, rows)| {
            rows.iter().map(|revision| RevisionRecord {
                artifact_id: artifact_id.clone(),
                revision: revision.clone(),
            })
        })
    }

    /// Takes a revision that is in the log.
    pub fn apply_revision(&mut self, record: RevisionRecord) {
        let rows = self.histories.entry(record.artifact_id).or_default();
        let rows = std::sync::Arc::make_mut(rows);
        // They come in the order they were written. One that comes twice is the same.
        match rows.binary_search_by_key(&record.revision.number, |row| row.number) {
            Ok(at) => rows[at] = record.revision,
            Err(at) => rows.insert(at, record.revision),
        }
    }

    /// Gives every artifact the number of the revision it shows, where its row says none: a Host
    /// wrote it that kept none.
    pub fn number_histories(&mut self) {
        for (artifact_id, artifact) in &mut self.artifacts {
            if artifact.revision != 0 || !keeps_history(&artifact.kind) {
                continue;
            }
            let rows = self.histories.get(artifact_id);
            let last = rows
                .and_then(|rows| rows.last())
                .map_or(0, |row| row.number);
            let number = last + (artifact.revisions.len() as u64).max(1);
            std::sync::Arc::make_mut(artifact).revision = number;
        }
    }

    /// Everything the artifact was, the oldest first.
    pub(super) fn past<'a>(&'a self, artifact: &'a Artifact) -> Vec<Past<'a>> {
        let mut past: Vec<Past<'_>> = self
            .rows(&artifact.artifact_id)
            .iter()
            .map(|row| Past {
                revision: Cow::Borrowed(row),
                here: None,
            })
            .collect();
        let mut last = past.last().map_or(0, |past| past.revision.number);
        let mut older: Vec<&reports::Revision> = artifact.revisions.iter().collect();
        older.sort_by(|a, b| (a.created_at, &a.version).cmp(&(b.created_at, &b.version)));
        for kept in &older {
            last += 1;
            past.push(Past {
                revision: Cow::Owned(of_older(last, kept)),
                here: Some(&kept.payload),
            });
        }
        // An older Host changed it since, or it was made before histories were kept.
        if past.is_empty() || (older.is_empty() && artifact.revision > last) {
            let number = artifact.revision.max(last + 1);
            let nobody = Change {
                by: &Author::Unknown,
                restored_from: None,
                published: false,
                page: None,
            };
            let (revision, _) = artifact.as_revision(number, &nobody, Vec::new());
            past.push(Past {
                revision: Cow::Owned(revision),
                here: Some(&artifact.payload),
            });
        }
        past
    }

    /// What an artifact said at one of its revisions, whatever became of its files since. `None`:
    /// it has none with this number, or the bytes of it are not on this computer. `body` reads
    /// what is kept beside the log.
    pub fn said_at(
        &self,
        artifact_id: &str,
        number: u64,
        body: &dyn Fn(&Blob) -> Option<Map<String, Value>>,
    ) -> Option<Says> {
        let artifact = self.any(artifact_id)?;
        let past = self.past(artifact);
        let found = past.iter().rfind(|past| past.revision.number == number)?;
        let payload = match found.here {
            Some(here) => here.clone(),
            None => body(&found.revision.body)?,
        };
        Some(found.revision.says(artifact, payload))
    }

    /// Whether a page once had this version, and if so whether it said the same then.
    pub(in crate::artifacts) fn said_under(
        &self,
        artifact: &Artifact,
        version: &str,
        (payload, page): (&Map<String, Value>, &Page),
        body: &dyn Fn(&Blob) -> Option<Map<String, Value>>,
    ) -> Option<bool> {
        let past = self.past(artifact);
        let found = past
            .iter()
            .rev()
            .find(|past| past.revision.version == version)?;
        let revision = &found.revision;
        // The same fields may come in another order: then the digest says nothing.
        let same = revision.body == Blob::of(&written(payload))
            || match found.here {
                Some(here) => here == payload,
                None => body(&revision.body).as_ref() == Some(payload),
            };
        Some(same && revision.page.as_ref() == Some(page))
    }

    /// The number of the revision that says what stands in an artifact's own fields. One as its
    /// owner is shown it ([`Artifact::as_shown`]) says what the last revision of all says.
    pub fn current_revision(&self, artifact: &Artifact) -> u64 {
        if artifact.there.is_some() {
            return artifact.revision;
        }
        let known = self.rows(&artifact.artifact_id).last();
        let last = known.map_or(0, |row| row.number) + artifact.revisions.len() as u64;
        last.max(artifact.revision).max(1)
    }

    /// Whether no row says what is shown of an artifact: a Host wrote it last that kept none.
    pub fn is_unwritten(&self, artifact_id: &str) -> bool {
        let Some(artifact) = self.any(artifact_id) else {
            return false;
        };
        let number = self.current_revision(&artifact.as_shown());
        let rows = self.rows(artifact_id);
        rows.binary_search_by_key(&number, |row| row.number)
            .is_err()
    }

    /// Whether an artifact plays other files now than it did at one of its revisions. A picture or
    /// a title that is new is no other recording. `false` where that revision is not known.
    pub fn plays_another(&self, artifact: &Artifact, number: u64, published: &MediaBook) -> bool {
        let rows = self.rows(&artifact.artifact_id);
        let Ok(at) = rows.binary_search_by_key(&number, |row| row.number) else {
            return false;
        };
        let played = |id: &str| {
            let asset = published.get(id);
            asset.is_some_and(|asset| !asset.mime_type.starts_with("image/"))
        };
        let mut now = BTreeSet::new();
        for value in artifact.payload.values() {
            files_named(value, &played, &mut now);
        }
        let then = rows[at].files.iter().filter(|id| played(id));
        now.retain(|id| played(id));
        then.ne(now.iter())
    }

    /// The published files that only earlier revisions name, by the name they are kept under, with
    /// their sizes: what these histories keep beside their own bytes.
    pub fn earlier_files(&self, published: &MediaBook) -> BTreeMap<String, u64> {
        let known = |id: &str| published.get(id).is_some();
        let (mut now, mut then) = (BTreeSet::new(), BTreeSet::new());
        for artifact in self
            .artifacts()
            .filter(|artifact| artifact.deleted_at.is_none())
        {
            for value in artifact.payload.values() {
                files_named(value, &known, &mut now);
            }
            let rows = self.rows(&artifact.artifact_id);
            if let Some((shown, earlier)) = rows.split_last() {
                now.extend(shown.files.iter().cloned());
                then.extend(earlier.iter().flat_map(|row| row.files.iter().cloned()));
            }
        }
        let assets = then.difference(&now).filter_map(|id| published.get(id));
        assets.map(|asset| (asset.blob(), asset.bytes)).collect()
    }

    /// What of the history of an artifact is asked for, for its owner or for an agent. An agent
    /// is told of a revision that others had a part in, and is not given it.
    pub fn history(
        &self,
        artifact_id: &str,
        wanted: Wanted<'_>,
        side: Side,
    ) -> Result<History, Refused> {
        let Some(artifact) = self.get(artifact_id) else {
            return refuse("artifact not found");
        };
        if !keeps_history(&artifact.kind) {
            return refuse(format!("a {} keeps no history", artifact.kind));
        }
        let current = self.current_revision(&artifact.for_side(side));
        let past = self.past(artifact);
        let found = match wanted {
            Wanted::Page { limit, offset } => {
                let skip = usize::try_from(offset.max(0)).unwrap_or(usize::MAX);
                let most = usize::try_from(limit.clamp(1, 100)).unwrap_or(100);
                let newest = past.iter().rev().skip(skip);
                return Ok(History::Listed {
                    rows: newest
                        .take(most)
                        .map(|past| past.row(side, artifact))
                        .collect(),
                    current,
                    has_more: past.len() > skip.saturating_add(most),
                });
            }
            Wanted::Version(version) => {
                past.iter().rev().find(|past| past.is_called(version, side))
            }
            Wanted::Number(number) => past.iter().find(|past| past.revision.number == number),
        };
        let Some(found) = found else {
            return Err(refusal(
                REVISION_NOT_FOUND,
                Some(current),
                "report revision not found",
            ));
        };
        if found.is_closed_to(side) {
            return forbid(
                "others in the organization had a part in this revision: \
                 read it there, with `pod-admin org artifact show`",
            );
        }
        let mut row = json!({ "artifact_id": artifact_id });
        if let (Some(row), Value::Object(told)) = (row.as_object_mut(), found.row(side, artifact)) {
            row.extend(told);
        }
        Ok(History::One(Box::new(One {
            row,
            here: found.here.cloned(),
            body: found.revision.body.clone(),
            page: found.revision.page.clone(),
        })))
    }
}
