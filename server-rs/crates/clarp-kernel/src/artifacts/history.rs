//! The history of an artifact: what it said, revision by revision, who wrote each one, and how an
//! earlier one is brought back.
//!
//! Every kind keeps its history, but for the few that are a request, a plan, or a card the Host
//! itself keeps up to date ([`keeps_history`]): an approval that was answered must not come back
//! to life because somebody restored how it once stood.
//!
//! A revision is a small row of its own in the agent's log ([`RevisionRecord`]): its number, what
//! it was called, who wrote it, and the digests its bytes are known by. The bytes lie beside the
//! log, once for all revisions that say the same: the payload as a [`Blob`], the page of a report
//! or a form as a [`Page`]. The artifact's own row says what it says now and nothing of what it
//! said before. A change therefore costs what the artifact weighs, however often it was changed.
//!
//! An older Host kept what a report had been in the artifact's own row, payloads and all
//! ([`Artifact::revisions`]), and nothing for the other kinds. Such a row is read as it is: its
//! revisions have the numbers of the order they were always listed in, and are written in this
//! form when the artifact is changed next. What an artifact says that no revision tells is listed
//! as its newest one, by nobody known.
//!
//! A native layout has two kinds of change. What is published (its layout, its title) makes a
//! revision. Its live data changes many times an hour and makes none; it is written down only
//! before something replaces it, so that it can be brought back.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use clarp_artifacts::native_ui;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::reports::{self, Page};
use super::{
    Artifact, ArtifactBook, Ctx, Refused, Why, browser_handoffs, chapters, refuse, render_spec,
};
use crate::media::MediaBook;

/// The kind has a life of its own, or was answered: nothing of it is brought back.
pub const NOT_RESTORABLE: &str = "not_restorable";
/// The artifact was changed since the caller read it.
pub const REVISION_CONFLICT: &str = "revision_conflict";
/// The artifact never had that revision.
pub const REVISION_NOT_FOUND: &str = "revision_not_found";
/// It had, but this computer does not have the bytes of it.
pub const REVISION_NOT_KEPT: &str = "revision_not_kept";
/// The answers are to a form that says something else now.
pub const FORM_CHANGED: &str = "form_changed";

/// The longest name a version may have.
pub const LABEL_MOST: usize = 40;

/// What a refusal about a revision is: its code, the revision the artifact has now, and the words.
pub(super) fn refusal(
    code: &'static str,
    current: Option<u64>,
    message: impl Into<String>,
) -> Refused {
    Refused {
        why: Why::Revision { code, current },
        message: message.into(),
    }
}

/// What a caller that read another revision than the one that is shown is refused with.
fn changed_since(shown: u64) -> Refused {
    refusal(
        REVISION_CONFLICT,
        Some(shown),
        format!("the artifact was changed: it is at revision {shown} now"),
    )
}

/// Whether artifacts of this kind keep what they were. A kind added later does, unless it is
/// named here.
pub fn keeps_history(kind: &str) -> bool {
    !matches!(
        kind,
        "decision" | "question" | "plan" | "widget" | browser_handoffs::KIND
    )
}

/// Who wrote a revision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Author {
    /// A person, from an app.
    Human,
    /// An agent, by the name it had then: its turn wrote it, also one a person's message began.
    Agent(String),
    /// Nobody can say: written before authors were kept, or by a program that proved no turn.
    #[default]
    Unknown,
}

impl Author {
    fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Human => f.write_str("human"),
            Self::Agent(name) => write!(f, "agent:{name}"),
            Self::Unknown => f.write_str("unknown"),
        }
    }
}

impl From<&str> for Author {
    fn from(text: &str) -> Self {
        match text.strip_prefix("agent:") {
            Some(name) if !name.is_empty() => Self::Agent(name.to_owned()),
            _ if text == "human" => Self::Human,
            _ => Self::Unknown,
        }
    }
}

impl Serialize for Author {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Author {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Ok(Self::from(text.as_str()))
    }
}

/// The payload of a revision, by what it is. The bytes are kept beside the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub sha256: String,
    pub size: u64,
}

impl Blob {
    pub fn of(bytes: &[u8]) -> Self {
        let sha256 = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            sha256,
            size: bytes.len() as u64,
        }
    }

    /// The name it is kept under: one no published file and no page has, so that what takes one
    /// of those away can never take a revision with it.
    pub fn name(&self) -> String {
        format!("{}{REVISION_ENDING}", self.sha256)
    }
}

/// How the names of kept revisions end.
pub const REVISION_ENDING: &str = ".revision.json";

/// A payload as its revision keeps it.
pub(super) fn written(payload: &Map<String, Value>) -> Vec<u8> {
    // Only a map with keys that are no texts could fail to be written.
    serde_json::to_vec(payload)
        .unwrap_or_else(|_| Value::Object(payload.clone()).to_string().into_bytes())
}

/// The payload a revision kept, read back: `None` for bytes that are none.
pub fn payload_of(bytes: &[u8]) -> Option<Map<String, Value>> {
    serde_json::from_slice(bytes).ok()
}

/// What an artifact was at one point, without the bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    /// 1, 2, 3… of this artifact.
    pub number: u64,
    /// The version the payload named itself by, as reports, forms and releases do.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// What its maker called this version ("v2").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version_label: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Author::is_unknown")]
    pub author: Author,
    /// The revision it brought back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<u64>,
    pub body: Blob,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Page>,
    /// The published files it names anywhere, by id: they stay for as long as it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl Revision {
    /// The version a client that knows no numbers names it by.
    pub fn shown_version(&self) -> String {
        [&self.version, &self.version_label]
            .into_iter()
            .find(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| self.number.to_string())
    }

    /// What a list shows of it.
    fn row(&self) -> Value {
        json!({
            "version": self.shown_version(),
            "title": self.title,
            "summary": self.summary,
            "created_at": self.created_at,
            "revision": self.number,
            "version_label": Some(&self.version_label).filter(|label| !label.is_empty()),
            "author": self.author,
            "restored_from": self.restored_from,
            "size": self.body.size + self.page.as_ref().map_or(0, |page| page.bytes),
        })
    }
}

/// What the log keeps of a revision: written once, with the change that made it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevisionRecord {
    pub artifact_id: String,
    #[serde(flatten)]
    pub revision: Revision,
}

impl RevisionRecord {
    /// The key of its row in the log.
    pub fn key(&self) -> String {
        format!("ar-{}/{}", self.artifact_id, self.revision.number)
    }
}

/// A revision to be written: its bytes are kept beside the log before its row is.
#[derive(Debug, Clone, PartialEq)]
pub struct Fresh {
    pub record: RevisionRecord,
    pub body: Vec<u8>,
}

/// What is known of the change that makes a revision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change<'a> {
    pub by: &'a Author,
    /// The revision it brings back.
    pub restored_from: Option<u64>,
    /// It is published as a version, also where only the live data of a native layout differs.
    pub published: bool,
    /// The page that came with it.
    pub page: Option<&'a str>,
}

/// One revision, with its payload where that is not beside the log yet.
struct Past<'a> {
    revision: Cow<'a, Revision>,
    here: Option<&'a Map<String, Value>>,
}

/// What is asked of the history of an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted<'a> {
    /// A page of it, the newest first.
    Page { limit: i64, offset: i64 },
    /// The newest revision with this version.
    Version(&'a str),
    /// The revision with this number.
    Number(u64),
}

/// One revision as it is shown, but for its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct One {
    /// What a list shows of it, and the artifact's id.
    pub row: Value,
    /// Its payload, where that is not beside the log ([`One::body`]).
    pub here: Option<Map<String, Value>>,
    pub body: Blob,
    pub page: Option<Page>,
}

/// The answer to what was asked of a history.
#[derive(Debug, Clone, PartialEq)]
pub enum History {
    Listed {
        rows: Vec<Value>,
        /// The number of the revision the artifact shows now.
        current: u64,
        has_more: bool,
    },
    One(Box<One>),
}

/// Adds the published files a value names, in any text of it: by the path this Host serves them
/// under, by the address a message shows them with, or by the id alone where `known` has it.
pub fn files_named(value: &Value, known: &dyn Fn(&str) -> bool, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => files_in(text, known, found),
        Value::Array(items) => items.iter().for_each(|item| files_named(item, known, found)),
        Value::Object(fields) => fields
            .values()
            .for_each(|item| files_named(item, known, found)),
        _ => {}
    }
}

fn files_in(text: &str, known: &dyn Fn(&str) -> bool, found: &mut BTreeSet<String>) {
    const LONGEST: usize = 180;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    for lead in ["/media/", "clarp-media://asset/"] {
        for (at, _) in text.match_indices(lead) {
            let rest = &text[at + lead.len()..];
            let end = rest.bytes().position(|byte| !plain(byte));
            let id = &rest[..end.unwrap_or(rest.len())];
            if (1..=LONGEST).contains(&id.len()) {
                found.insert(id.to_owned());
            }
        }
    }
    if (1..=LONGEST).contains(&text.len()) && text.bytes().all(plain) && known(text) {
        found.insert(text.to_owned());
    }
}

/// The name of a version as it is kept: one short line, or none.
pub fn label(given: &Value) -> Result<String, Refused> {
    let text = match given {
        Value::Null => "",
        Value::String(text) => text.as_str(),
        _ => return refuse("version_label must be text"),
    };
    let text = clarp_speech::markup::strip_hidden_blocks(text);
    let text = text.trim();
    if text.chars().any(char::is_control) || text.chars().count() > LABEL_MOST {
        return refuse(format!(
            "version_label must be one line of at most {LABEL_MOST} characters"
        ));
    }
    Ok(text.to_owned())
}

/// What of a native layout's payload its live data makes: the data, and the layout as it is shown
/// with that data in it. What the layout is without it is its `definition`.
const LIVE: [&str; 3] = ["data", "spec", "desktop_layout"];

/// A payload without what is no part of what an artifact says: the counter of a native layout's
/// live changes, and what its live data makes where that is not asked about.
fn told<'a>(
    kind: &str,
    payload: &'a Map<String, Value>,
    data: bool,
) -> impl Iterator<Item = (&'a String, &'a Value)> + Clone {
    let live = kind == native_ui::KIND;
    payload.iter().filter(move |(key, _)| {
        !live || (*key != "revision" && (data || !LIVE.contains(&key.as_str())))
    })
}

fn same_payload(
    kind: &str,
    one: &Map<String, Value>,
    other: &Map<String, Value>,
    data: bool,
) -> bool {
    told(kind, one, data).count() == told(kind, other, data).count()
        && told(kind, one, data).all(|(key, value)| other.get(key) == Some(value))
}

impl Artifact {
    /// Whether it says what `other` says. `data`: the live data of a native layout counts.
    fn says(&self, other: &Self, data: bool) -> bool {
        self.title == other.title
            && self.summary == other.summary
            && self.version_label == other.version_label
            && self.page == other.page
            && same_payload(&self.kind, &self.payload, &other.payload, data)
    }

    /// Whether this is what a revision tells.
    fn is_told_by(&self, revision: &Revision) -> bool {
        self.title == revision.title
            && self.summary == revision.summary
            && self.version_label == revision.version_label
            && self.page == revision.page
            && Blob::of(&written(&self.payload)) == revision.body
    }

    /// The revision that says what the artifact says now.
    fn as_revision(&self, number: u64, made: &Change<'_>, files: Vec<String>) -> (Revision, Vec<u8>) {
        let body = written(&self.payload);
        let revision = Revision {
            number,
            version: reports::version_of(&self.payload),
            version_label: self.version_label.clone(),
            title: self.title.clone(),
            summary: self.summary.clone(),
            created_at: self.updated_at,
            author: made.by.clone(),
            restored_from: made.restored_from,
            body: Blob::of(&body),
            page: self.page.clone(),
            files,
        };
        (revision, body)
    }
}

/// The revision an older Host kept in the artifact's row, by the number it has in its order.
fn of_older(number: u64, kept: &reports::Revision) -> Revision {
    Revision {
        number,
        version: kept.version.clone(),
        version_label: String::new(),
        title: kept.title.clone(),
        summary: kept.summary.clone(),
        created_at: kept.created_at,
        author: Author::Unknown,
        restored_from: None,
        body: Blob::of(&written(&kept.payload)),
        page: Some(kept.page.clone()),
        files: Vec::new(),
    }
}

impl ArtifactBook {
    /// The revisions that are rows of the log, the oldest first.
    fn rows(&self, artifact_id: &str) -> &[Revision] {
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
            let last = rows.and_then(|rows| rows.last()).map_or(0, |row| row.number);
            let number = last + (artifact.revisions.len() as u64).max(1);
            std::sync::Arc::make_mut(artifact).revision = number;
        }
    }

    /// Everything the artifact was, the oldest first.
    fn past<'a>(&'a self, artifact: &'a Artifact) -> Vec<Past<'a>> {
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

    /// Whether a page once had this version, and if so whether it said the same then.
    pub(super) fn said_under(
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

    /// The number of the revision an artifact shows now.
    pub fn current_revision(&self, artifact: &Artifact) -> u64 {
        let known = self.rows(&artifact.artifact_id).last();
        let last = known.map_or(0, |row| row.number) + artifact.revisions.len() as u64;
        last.max(artifact.revision).max(1)
    }

    /// What of the history of an artifact is asked for.
    pub fn history(&self, artifact_id: &str, wanted: Wanted<'_>) -> Result<History, Refused> {
        let Some(artifact) = self.get(artifact_id) else {
            return refuse("artifact not found");
        };
        if !keeps_history(&artifact.kind) {
            return refuse(format!("a {} keeps no history", artifact.kind));
        }
        let past = self.past(artifact);
        let found = match wanted {
            Wanted::Page { limit, offset } => {
                let skip = usize::try_from(offset.max(0)).unwrap_or(usize::MAX);
                let most = usize::try_from(limit.clamp(1, 100)).unwrap_or(100);
                let newest = past.iter().rev().skip(skip);
                return Ok(History::Listed {
                    rows: newest
                        .take(most)
                        .map(|past| past.revision.row())
                        .collect(),
                    current: self.current_revision(artifact),
                    has_more: past.len() > skip.saturating_add(most),
                });
            }
            Wanted::Version(version) => past
                .iter()
                .rev()
                .find(|past| past.revision.shown_version() == version),
            Wanted::Number(number) => past.iter().find(|past| past.revision.number == number),
        };
        let Some(found) = found else {
            let current = Some(self.current_revision(artifact));
            return Err(refusal(
                REVISION_NOT_FOUND,
                current,
                "report revision not found",
            ));
        };
        let mut row = found.revision.row();
        row["artifact_id"] = json!(artifact_id);
        Ok(History::One(Box::new(One {
            row,
            here: found.here.cloned(),
            body: found.revision.body.clone(),
            page: found.revision.page.clone(),
        })))
    }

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
            audio_chapters_validated: chapters::hold(&current.kind, &payload, ctx.published),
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

    /// The artifact that names a published file, now or in any revision of it. One that was
    /// discarded names nothing: discarding it is what lets its files go.
    pub fn using(&self, file: &str) -> Option<&Artifact> {
        let names = |payload: &Map<String, Value>| {
            let mut found = BTreeSet::new();
            for value in payload.values() {
                files_named(value, &|id| id == file, &mut found);
            }
            found.contains(file)
        };
        self.artifacts()
            .filter(|artifact| artifact.deleted_at.is_none())
            .find(|artifact| {
                let rows = self.rows(&artifact.artifact_id);
                rows.iter().any(|row| row.files.iter().any(|id| id == file))
                    || names(&artifact.payload)
                    || artifact.revisions.iter().any(|old| names(&old.payload))
            })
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
