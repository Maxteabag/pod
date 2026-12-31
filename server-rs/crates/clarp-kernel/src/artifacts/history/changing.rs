//! What a change makes of an artifact's history, and how an earlier revision is brought back.

use std::collections::{BTreeMap, BTreeSet};

use clarp_artifacts::native_ui;
use serde_json::{Map, Value, json};

use super::super::{Artifact, ArtifactBook, Ctx, Made, Refused, chapters, refuse, render_spec};
use super::{
    Author, Change, Fresh, NOT_RESTORABLE, Page, REVISION_NOT_FOUND, REVISION_NOT_KEPT, Revision,
    RevisionRecord, changed_since, files_in, files_named, keeps_history, refusal, written,
};
use crate::media::MediaBook;

impl ArtifactBook {
    /// Writes down what a change makes of an artifact's history: gives `after` the number of the
    /// revision it shows, and answers the revisions that are to be kept with it. None for a change
    /// that says nothing new. What was not written down before comes first: what an older Host
    /// kept, and what nobody did.
    pub fn chronicle(
        &self,
        after: &mut Artifact,
        change: &Change<'_>,
        published: &MediaBook,
        page: &dyn Fn(&Page) -> Option<String>,
    ) -> Vec<Fresh> {
        if !keeps_history(&after.kind) {
            return Vec::new();
        }
        let before = self.any(&after.artifact_id);
        let publishes = change.published || change.restored_from.is_some();
        if before.is_some_and(|before| before.says(after, publishes)) {
            return Vec::new();
        }
        let files = |payload: &Map<String, Value>, page: Option<&str>| {
            let mut found = BTreeSet::new();
            let known = |id: &str| published.get(id).is_some();
            for value in payload.values() {
                files_named(value, &known, &mut found);
            }
            if let Some(page) = page {
                files_in(page, &known, &mut found);
            }
            found.into_iter().collect::<Vec<_>>()
        };
        let mut fresh = Vec::new();
        let mut keep = |revision: Revision, body: Vec<u8>| {
            fresh.push(Fresh {
                record: RevisionRecord {
                    artifact_id: after.artifact_id.clone(),
                    revision,
                },
                body,
            });
        };
        let mut last = 0;
        if let Some(before) = before {
            let past = self.past(before);
            for past in &past {
                last = past.revision.number;
                if let Some(here) = past.here {
                    let mut revision = past.revision.clone().into_owned();
                    let kept = revision.page.as_ref().and_then(page);
                    revision.files = files(here, kept.as_deref());
                    keep(revision, written(here));
                }
            }
            // What it said since then is lost when this change replaces it, so it is kept too. The
            // live data of a layout is lost only by a change that brings other data.
            let told = past.last().is_some_and(|last| before.is_told_by(&last.revision));
            let live = before.kind == native_ui::KIND
                && before.payload.get("data") == after.payload.get("data");
            if !told && !live {
                last += 1;
                let nobody = Change {
                    by: &Author::Unknown,
                    restored_from: None,
                    published: false,
                    page: None,
                };
                let kept = before.page.as_ref().and_then(page);
                let files = files(&before.payload, kept.as_deref());
                let (revision, body) = before.as_revision(last, &nobody, files);
                keep(revision, body);
            }
        }
        let number = last + 1;
        let kept = match change.page {
            Some(_) => None,
            None => after.page.as_ref().and_then(page),
        };
        let files = files(&after.payload, change.page.or(kept.as_deref()));
        let (revision, body) = after.as_revision(number, change, files);
        keep(revision, body);
        after.revision = number;
        after.revisions = Vec::new();
        fresh
    }

    /// What publishing a version comes to: one that says what the artifact says already changes
    /// nothing, and the artifact stays as it is, the time it was changed with it.
    pub fn unless_said(&self, made: Made) -> Made {
        let next = &made.artifact;
        let same = |now: &&Artifact| now.status == next.status && now.says(next, true);
        match self.get(&next.artifact_id).filter(same) {
            Some(now) => Made {
                artifact: now.clone(),
                changed: false,
                ..made
            },
            None => made,
        }
    }

    /// An earlier revision brought back: the artifact says what it said then, as a new revision.
    /// Its state and the answers it was given stay as they are. Answers the artifact, and whether
    /// that changes anything: one that says the same already is left as it is.
    pub fn restored(
        &self,
        artifact_id: &str,
        number: u64,
        expected: Option<u64>,
        ctx: &mut Ctx<'_>,
    ) -> Result<(Artifact, bool), Refused> {
        let Some(current) = self.get(artifact_id) else {
            return refuse("artifact not found");
        };
        let shown = self.current_revision(current);
        let no = |code, why: String| Err(refusal(code, Some(shown), why));
        if !keeps_history(&current.kind) {
            return no(
                NOT_RESTORABLE,
                format!("a {} has a life of its own and cannot be restored", current.kind),
            );
        }
        if current.kind == render_spec::KIND && current.status == "completed" {
            return no(
                NOT_RESTORABLE,
                "this form was answered and cannot be restored".to_owned(),
            );
        }
        self.still_at(artifact_id, expected)?;
        let past = self.past(current);
        let Some(found) = past.iter().find(|past| past.revision.number == number) else {
            return no(
                REVISION_NOT_FOUND,
                format!("the artifact has no revision {number}"),
            );
        };
        let revision = &found.revision;
        let lost = |what: &str| {
            no(
                REVISION_NOT_KEPT,
                format!("{what} of revision {number} is not kept on this computer"),
            )
        };
        let payload = match found.here {
            Some(here) => here.clone(),
            None => match (ctx.body)(&revision.body) {
                Some(kept) => kept,
                None => return lost("the content"),
            },
        };
        if revision.page.as_ref().is_some_and(|page| (ctx.page)(page).is_none()) {
            return lost("the page");
        }
        if let Some(file) = lost_file(&payload, ctx.published) {
            return lost(&format!("the file {file}"));
        }
        let mut next = Artifact {
            title: revision.title.clone(),
            summary: revision.summary.clone(),
            version_label: revision.version_label.clone(),
            page: revision.page.clone(),
            audio_chapters_validated: chapters::hold(&current.kind, &payload, &|id| {
                ctx.published.get(id).is_some()
            }),
            payload,
            ..current.clone()
        };
        if next.says(current, true) {
            return Ok((current.clone(), false));
        }
        if let Some(live) = current.payload.get("revision").and_then(Value::as_u64)
            && current.kind == native_ui::KIND
        {
            // The counter of live changes only ever goes up: an app that holds an older one must
            // not take this for what it has.
            next.payload.insert("revision".to_owned(), json!(live + 1));
        }
        next.updated_at = ctx.now_ms.max(current.updated_at + 1);
        Ok((next, true))
    }

    /// An artifact for each of these published files that one names, now or in any revision of it.
    /// One that was discarded names nothing: discarding it is what lets its files go. `page` reads
    /// the page of a report that no row tells the files of.
    pub fn naming(
        &self,
        files: &BTreeSet<String>,
        page: &dyn Fn(&Page) -> Option<String>,
    ) -> BTreeMap<String, &Artifact> {
        let mut named = BTreeMap::new();
        for artifact in self.artifacts().filter(|artifact| artifact.deleted_at.is_none()) {
            let rows = self.rows(&artifact.artifact_id);
            let mut found: BTreeSet<String> = rows.iter().flat_map(|row| row.files.clone()).collect();
            let older = artifact.revisions.iter().map(|old| &old.payload);
            for value in older.chain([&artifact.payload]).flat_map(Map::values) {
                files_named(value, &|id| files.contains(id), &mut found);
            }
            let told = |page: &&Page| rows.iter().any(|row| row.page.as_ref() == Some(page));
            let pages = artifact.revisions.iter().map(|old| &old.page);
            for unread in pages.chain(&artifact.page).filter(|page| !told(page)) {
                if let Some(content) = page(unread) {
                    files_in(&content, &|_| false, &mut found);
                }
            }
            for file in found.into_iter().filter(|file| files.contains(file)) {
                named.entry(file).or_insert(artifact);
            }
        }
        named
    }

    /// Fails when the artifact is not at the revision its caller read.
    pub fn still_at(&self, artifact_id: &str, expected: Option<u64>) -> Result<(), Refused> {
        let (Some(expected), Some(current)) = (expected, self.get(artifact_id)) else {
            return Ok(());
        };
        let shown = self.current_revision(current);
        if expected == shown {
            return Ok(());
        }
        Err(changed_since(shown))
    }
}

/// The first file of its own that a payload plays or opens (`url`, at any depth) and this agent
/// does not have any more.
fn lost_file(payload: &Map<String, Value>, published: &MediaBook) -> Option<String> {
    payload.iter().find_map(|(key, value)| match value {
        Value::String(url) if key == "url" => {
            let id = url.strip_prefix("/media/")?;
            published.get(id).is_none().then(|| id.to_owned())
        }
        Value::Object(fields) => lost_file(fields, published),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_object)
            .find_map(|fields| lost_file(fields, published)),
        _ => None,
    })
}
