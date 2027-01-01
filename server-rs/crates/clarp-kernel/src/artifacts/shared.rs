//! An artifact that an organization has too, and what others there made of it.
//!
//! What stands in the artifact's own fields was written on this side alone. That is what every
//! reader is given who asks for the artifact and nothing more: agents, janitors, tools. What
//! others had a part in stands apart, in [`There`], and only the owner is shown it
//! ([`Artifact::as_shown`]). It was written by people and agents of an organization, and no agent
//! is to take it for its own words.
//!
//! Both have one history, with one row of numbers. A row that others had a part in says so
//! ([`Revision::others`]), and an agent is told of it no more than that there is one.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::chapters::{self, Files};
use super::decisions::Decision;
use super::history::{
    Author, Blob, Change, Fresh, InOrg, NamesFiles, Revision, RevisionRecord, changed_since,
    files_of, written,
};
use super::reports::{self, Page};
use super::{Artifact, ArtifactBook, Refused, TYPES, for_others, refuse, validate};
use crate::media::MediaBook;

/// The field of a link that is only for this computer (`clarp_org::link::INTERNAL`). Whoever is
/// shown a link is shown it without.
pub const INTERNAL: &str = "kept";
/// The field in there that has what is told in the place of what stands in the link itself
/// (`clarp_org::link::SO`).
pub const SO: &str = "so";

/// What an artifact says, apart from which one it is and how it stands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Says {
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version_label: String,
    pub payload: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Page>,
}

/// What is shown of an artifact that others had a part in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct There {
    #[serde(flatten)]
    pub says: Says,
    /// The number of the revision that says this.
    pub revision: u64,
}

/// For whom an artifact is read or written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Its owner in person: all of it.
    Owner,
    /// An agent, or a program: what was written on this side alone.
    Agent,
    /// What tells its owner of it in words of its own: the voice in a call, a janitor, a check. It
    /// reads what an agent reads, but for what the Host asks the owner: there it finds the names
    /// that the owner knows people by, and nothing of how they are reached.
    Narrator,
}

/// A revision that was made in the organization, or one that was made here and has to go on top of
/// those.
#[derive(Debug, Clone, PartialEq)]
pub struct Arrival {
    /// What it says, with the owner's own words where the others have a mark.
    pub says: Says,
    /// What it is there. `None`: the organization does not have it. It is a change that waits
    /// here, put together with what came before it.
    pub org: Option<InOrg>,
    /// Somebody else had a part in it.
    pub others: bool,
    pub author: Author,
    /// When it was made, by the clock of the organization's server. `None`: it is made now.
    pub made_at: Option<i64>,
    /// The revision here that it brought back.
    pub restored_from: Option<u64>,
}

/// What became of a shared artifact, as one change of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Linked {
    /// The revision shown here that this was worked out from. When another one is shown by now,
    /// nothing is written.
    pub at: Option<u64>,
    /// Where it is shared from now on.
    pub link: Option<Value>,
    /// A revision here that says what this one there says.
    pub same: Option<(u64, InOrg)>,
    /// What was made there since, the oldest first. The last is shown from now on.
    pub arrivals: Vec<Arrival>,
    /// Revisions here, by their numbers, as they are told from now on: they say what they said,
    /// and call their files by other names.
    pub again: Vec<(u64, Says)>,
}

/// What a change of a shared artifact writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    pub artifact: Artifact,
    /// Revisions to be kept, each in the place of the row that has its number, where one does.
    pub fresh: Vec<Fresh>,
    /// A row that was there already and is told more of now.
    pub marked: Option<RevisionRecord>,
}

/// Whether what came from an organization is what its kind is here, so that it can be shown as
/// one. Others wrote it, on computers with other rules or none. How long it is is no matter: it
/// was not made here. Chapters that would play something else are not shown of it
/// ([`Artifact::public_payload`]).
pub fn fits(says: &Says) -> Result<(), Refused> {
    let kind = says.kind.as_str();
    if !TYPES.contains(&kind) || !for_others(kind) {
        return refuse("unsupported artifact type");
    }
    let mut payload = Cow::Borrowed(&says.payload);
    if says.page.is_some() {
        // The page itself is kept apart: any text stands for it.
        let filled = reports::normalized(&Value::Object(says.payload.clone()))?;
        let mut filled = filled.as_object().cloned().unwrap_or_default();
        filled.insert("content".to_owned(), Value::String("A page".to_owned()));
        payload = Cow::Owned(filled);
    }
    validate::typed(&payload)?;
    validate::require_payload(kind, &payload, Files::Named)
}

impl Artifact {
    /// What stands in its own fields.
    pub fn says_itself(&self) -> Says {
        Says {
            kind: self.kind.clone(),
            title: self.title.clone(),
            summary: self.summary.clone(),
            version_label: self.version_label.clone(),
            payload: self.payload.clone(),
            page: self.page.clone(),
        }
    }

    /// The artifact with this in its own fields. How it stands is as it was.
    #[must_use]
    pub fn saying(&self, says: Says) -> Self {
        Self {
            audio_chapters_validated: chapters::hold(&says.kind, &says.payload, &|_| true),
            kind: says.kind,
            title: says.title,
            summary: says.summary,
            version_label: says.version_label,
            payload: says.payload,
            page: says.page,
            ..self.clone()
        }
    }

    /// The artifact as its owner is shown it: with what others made of it, where it is shared.
    pub fn as_shown(&self) -> Cow<'_, Self> {
        let Some(there) = &self.there else {
            return Cow::Borrowed(self);
        };
        Cow::Owned(Self {
            revision: there.revision,
            there: None,
            ..self.saying(there.says.clone())
        })
    }

    /// The artifact as agents read it: as it says itself. What the Host asks its owner in words of
    /// its own they read in the words that agents are told of it.
    fn as_told(&self) -> Cow<'_, Self> {
        let Some(decision) = self.decision.as_ref().and_then(Decision::for_agents) else {
            return Cow::Borrowed(self);
        };
        Cow::Owned(Self {
            title: decision.question.clone(),
            summary: decision.question.clone(),
            decision: Some(decision),
            ..self.clone()
        })
    }

    /// The artifact as a narrator reads it.
    fn as_narrated(&self) -> Cow<'_, Self> {
        let Some(decision) = self.decision.as_ref().and_then(Decision::for_narrators) else {
            return Cow::Borrowed(self);
        };
        Cow::Owned(Self {
            summary: decision.question.clone(),
            decision: Some(decision),
            ..self.clone()
        })
    }

    /// For whom it is read.
    pub fn for_side(&self, side: Side) -> Cow<'_, Self> {
        match side {
            Side::Owner => self.as_shown(),
            Side::Agent => self.as_told(),
            Side::Narrator => self.as_narrated(),
        }
    }

    /// The artifact with what was made of it in the organization, as this revision.
    fn changed_there(&self, arrival: &Arrival, revision: u64, updated_at: i64) -> Self {
        let says = arrival.says.clone();
        if arrival.others {
            return Self {
                there: Some(Box::new(There { says, revision })),
                updated_at,
                ..self.clone()
            };
        }
        Self {
            there: None,
            revision,
            updated_at,
            ..self.saying(says)
        }
    }

    /// Where it is shared, as anybody may be told. One that nobody else can read any more is not
    /// shared, whatever this computer still has to do about it there.
    pub fn link(&self) -> Option<Value> {
        let mut link = self.org_sync.clone()?;
        if let Some(fields) = link.as_object_mut()
            && let Some(mut internal) = fields.remove(INTERNAL)
        {
            if internal["private"] == true {
                return None;
            }
            if let Value::Object(so) = internal[SO].take() {
                fields.extend(so);
            }
        }
        Some(link)
    }
}

impl ArtifactBook {
    /// The last revision of this artifact there that says what was written on this side alone: what
    /// an agent's own text was made from, as far as the organization has it.
    pub fn own_there(&self, artifact_id: &str, org_artifact_id: &str) -> Option<u64> {
        let rows = self
            .rows(artifact_id)
            .iter()
            .rev()
            .filter(|row| !row.others);
        let mut known = rows.filter_map(|row| row.org.as_ref());
        known
            .find(|org| org.artifact_id == org_artifact_id)
            .map(|org| org.revision)
    }

    /// A book of this one artifact as its owner is shown it, for a change the owner makes: it is
    /// made of what was read.
    pub fn shown_alone(&self, artifact_id: &str) -> Option<Self> {
        let shown = self.any(artifact_id)?.as_shown().into_owned();
        let mut alone = Self::default();
        if let Some(rows) = self.histories.get(artifact_id) {
            alone.histories.insert(artifact_id.to_owned(), rows.clone());
        }
        alone.artifacts.insert(artifact_id.to_owned(), shown.into());
        Some(alone)
    }

    /// Takes what became of an artifact in the organization it is shared with. What was made
    /// there is a revision here, and the last one is shown from now on. Like a pin, a link by
    /// itself is no edit: when the artifact last changed stays what it was.
    pub fn linked(
        &self,
        artifact_id: &str,
        linked: &Linked,
        now: i64,
        published: &MediaBook,
        page: &dyn Fn(&Page) -> Option<String>,
    ) -> Result<Written, Refused> {
        let Some(current) = self.get(artifact_id) else {
            return refuse("artifact not found");
        };
        let shown = current.as_shown();
        let number = self.current_revision(&shown);
        if linked.at.is_some_and(|at| at != number) {
            return Err(changed_since(number));
        }
        let mut next = Artifact {
            org_sync: linked.link.clone(),
            ..current.clone()
        };
        let alone = linked.arrivals.is_empty() && linked.again.is_empty();
        if linked.same.is_none() && alone {
            return Ok(Written {
                artifact: next,
                fresh: Vec::new(),
                marked: None,
            });
        }
        let files = |payload: &Map<String, Value>, kept: Option<&Page>| {
            files_of(payload, kept.and_then(page).as_deref(), published)
        };
        let (mut fresh, mut last) = self.unwritten(current, false, &files);
        let marked = linked
            .same
            .as_ref()
            .and_then(|(number, org)| self.marked(artifact_id, *number, org, &mut fresh));
        next.revisions = Vec::new();
        if next.there.is_none() {
            next.revision = last;
        }
        for (number, says) in &linked.again {
            next = self.told_again(next, *number, says, &files, &mut fresh);
        }
        let now = now.max(shown.updated_at + 1);
        for arrival in &linked.arrivals {
            last += 1;
            next = next.changed_there(arrival, last, now);
            let told = next.as_shown();
            let named = files(&told.payload, told.page.as_ref());
            let change = Change {
                by: &arrival.author,
                restored_from: arrival.restored_from,
                published: true,
                page: None,
            };
            let (mut revision, body) = told.as_revision(last, &change, named);
            revision.org.clone_from(&arrival.org);
            revision.others = arrival.others;
            if let Some(made_at) = arrival.made_at {
                revision.created_at = made_at;
            }
            revision.kind = (told.kind != next.kind).then(|| told.kind.clone());
            fresh.push(Fresh {
                record: RevisionRecord {
                    artifact_id: artifact_id.to_owned(),
                    revision,
                },
                body,
            });
        }
        Ok(Written {
            artifact: next,
            fresh,
            marked,
        })
    }

    /// Has a revision say this from now on, and the artifact, where it shows that one. When it was
    /// made and by whom is as it was, and so is when the artifact last changed.
    fn told_again(
        &self,
        artifact: Artifact,
        number: u64,
        says: &Says,
        files: &NamesFiles<'_>,
        fresh: &mut Vec<Fresh>,
    ) -> Artifact {
        let new = fresh
            .iter()
            .position(|one| one.record.revision.number == number);
        let row = match new {
            Some(at) => Some(fresh.remove(at).record.revision),
            None => {
                let rows = self.rows(&artifact.artifact_id).iter();
                rows.rev().find(|row| row.number == number).cloned()
            }
        };
        let Some(row) = row else {
            return artifact;
        };
        let body = written(&says.payload);
        let revision = Revision {
            body: Blob::of(&body),
            page: says.page.clone(),
            files: files(&says.payload, says.page.as_ref()),
            ..row
        };
        let record = RevisionRecord {
            artifact_id: artifact.artifact_id.clone(),
            revision,
        };
        fresh.push(Fresh { record, body });
        match artifact.there.clone() {
            Some(there) if there.revision == number => Artifact {
                there: Some(Box::new(There {
                    says: says.clone(),
                    revision: number,
                })),
                ..artifact
            },
            _ if artifact.revision == number => artifact.saying(says.clone()),
            _ => artifact,
        }
    }

    /// Writes on a revision what it is in the organization: on one that is only being written
    /// now, or on its row, which is answered.
    fn marked(
        &self,
        artifact_id: &str,
        number: u64,
        org: &InOrg,
        fresh: &mut [Fresh],
    ) -> Option<RevisionRecord> {
        let mut unwritten = fresh.iter_mut().map(|one| &mut one.record.revision);
        if let Some(revision) = unwritten.find(|revision| revision.number == number) {
            revision.org = Some(org.clone());
            return None;
        }
        let row = self
            .rows(artifact_id)
            .iter()
            .find(|row| row.number == number)?;
        Some(RevisionRecord {
            artifact_id: artifact_id.to_owned(),
            revision: Revision {
                org: Some(org.clone()),
                ..row.clone()
            },
        })
    }
}
