//! What a change makes of an artifact's history, and how an earlier revision is brought back.

use std::collections::{BTreeMap, BTreeSet};

use clarp_artifacts::native_ui;
use serde_json::{Map, Value, json};

use super::super::shared::{Says, There};
use super::super::{Artifact, ArtifactBook, Ctx, Made, Refused, chapters, refuse, render_spec};
use super::{
    Author, Change, Fresh, NOT_RESTORABLE, Page, Past, REVISION_NOT_FOUND, REVISION_NOT_KEPT,
    Revision, RevisionRecord, changed_since, files_in, files_of, files_named, keeps_history,
    refusal, written,
};
use crate::media::MediaBook;

impl ArtifactBook {
    /// Writes down what a change makes of an artifact's history: gives `after` the numbers of the
    /// revisions it shows, and answers the revisions that are to be kept with it. None for a
    /// change that says nothing new. What was not written down before comes first: what an older
    /// Host kept, and what nobody did.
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
        let itself = before.is_none_or(|before| !before.says(after, publishes));
        let shown = before
            .is_none_or(|before| !before.as_shown().says(&after.as_shown(), publishes));
        if !itself && !shown {
            return Vec::new();
        }
        let files = |payload: &Map<String, Value>, kept: Option<&Page>| {
            files_of(payload, kept.and_then(page).as_deref(), published)
        };
        let (mut fresh, mut last) = match before {
            // The live data of a layout is lost only by a change that brings other data.
            Some(before) => {
                let live = before.kind == native_ui::KIND
                    && before.payload.get("data") == after.payload.get("data");
                self.unwritten(before, live, &files)
            }
            None => (Vec::new(), 0),
        };
        let kind = after.kind.clone();
        let mut write = |says: &Artifact, others: bool, files: Vec<String>| {
            last += 1;
            let (mut revision, body) = says.as_revision(last, change, files);
            revision.others = others;
            revision.kind = (says.kind != kind).then(|| says.kind.clone());
            fresh.push(Fresh {
                record: RevisionRecord {
                    artifact_id: says.artifact_id.clone(),
                    revision,
                },
                body,
            });
            last
        };
        // What others had a part in comes last: it is what is shown.
        if itself || after.there.is_none() {
            let named = match change.page {
                Some(content) => files_of(&after.payload, Some(content), published),
                None => files(&after.payload, after.page.as_ref()),
            };
            after.revision = write(after, false, named);
        }
        if after.there.is_some() {
            let shown = after.as_shown().into_owned();
            let named = files(&shown.payload, shown.page.as_ref());
            let number = write(&shown, true, named);
            if let Some(there) = &mut after.there {
                there.revision = number;
            }
        }
        after.revisions = Vec::new();
        fresh
    }

    /// The revisions of an artifact that no row tells yet, and the number of the last one it
    /// has: what an older Host kept, and what the artifact said since the last row. `lasts`: that
    /// is not lost by what comes now. `files` finds the files a payload and its page name.
    pub(in crate::artifacts) fn unwritten(
        &self,
        before: &Artifact,
        lasts: bool,
        files: &dyn Fn(&Map<String, Value>, Option<&Page>) -> Vec<String>,
    ) -> (Vec<Fresh>, u64) {
        let mut fresh = Vec::new();
        let mut last = 0;
        let mut keep = |mut revision: Revision, payload: &Map<String, Value>| {
            revision.files = files(payload, revision.page.as_ref());
            fresh.push(Fresh {
                record: RevisionRecord {
                    artifact_id: before.artifact_id.clone(),
                    revision,
                },
                body: written(payload),
            });
        };
        let past = self.past(before);
        for past in &past {
            last = past.revision.number;
            if let Some(here) = past.here {
                keep(past.revision.clone().into_owned(), here);
            }
        }
        // What it said since then is lost when a change replaces it, so it is kept too.
        let shown = before.as_shown();
        let told = past.last().is_some_and(|last| shown.is_told_by(&last.revision));
        if !told && !lasts {
            last += 1;
            let nobody = Change {
                by: &Author::Unknown,
                restored_from: None,
                published: false,
                page: None,
            };
            let (revision, _) = before.as_revision(last, &nobody, Vec::new());
            keep(revision, &before.payload);
        }
        (fresh, last)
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
        let Some(found) = past.iter().rfind(|past| past.revision.number == number) else {
            return no(
                REVISION_NOT_FOUND,
                format!("the artifact has no revision {number}"),
            );
        };
        // What others had a part in stood beside what the artifact said itself then.
        let itself = |past: &&Past<'_>| past.revision.number <= number && !past.revision.others;
        let own = past.iter().rfind(itself).unwrap_or(found);
        let says = |past: &Past<'_>| self.says_then(current, past, shown, ctx);
        let there = match found.revision.others {
            true => Some(Box::new(There {
                says: says(found)?,
                revision: found.revision.number,
            })),
            false => None,
        };
        let mut next = Artifact {
            there,
            ..current.saying(says(own)?)
        };
        next.audio_chapters_validated = chapters::hold(&next.kind, &next.payload, &|id| {
            ctx.published.get(id).is_some()
        });
        if next.says(current, true) && next.as_shown().says(&current.as_shown(), true) {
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

    /// What an artifact said at one of its revisions, whole. Refused where this computer does not
    /// have all of it any more: nothing comes back with a hole in it.
    fn says_then(
        &self,
        artifact: &Artifact,
        past: &Past<'_>,
        shown: u64,
        ctx: &Ctx<'_>,
    ) -> Result<Says, Refused> {
        let revision = &past.revision;
        let lost = |what: &str| {
            let number = revision.number;
            let why = format!("{what} of revision {number} is not kept on this computer");
            refusal(REVISION_NOT_KEPT, Some(shown), why)
        };
        let payload = match past.here {
            Some(here) => here.clone(),
            None => (ctx.body)(&revision.body).ok_or_else(|| lost("the content"))?,
        };
        if revision.page.as_ref().is_some_and(|page| (ctx.page)(page).is_none()) {
            return Err(lost("the page"));
        }
        if let Some(file) = lost_file(&payload, ctx.published) {
            return Err(lost(&format!("the file {file}")));
        }
        Ok(Says {
            kind: revision.kind.clone().unwrap_or_else(|| artifact.kind.clone()),
            title: revision.title.clone(),
            summary: revision.summary.clone(),
            version_label: revision.version_label.clone(),
            payload,
            page: revision.page.clone(),
        })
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
