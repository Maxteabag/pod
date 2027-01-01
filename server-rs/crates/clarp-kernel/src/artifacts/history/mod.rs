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
//!
//! An artifact that an organization has too has the revisions made there among its own
//! ([`InOrg`]). One that others had a part in ([`Revision::others`]) is for the owner to read:
//! an agent is told that there is one, and when it was made.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use clarp_artifacts::native_ui;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::reports::{self, Page};
use super::shared::{Says, Side};
use super::{Artifact, Refused, Why, browser_handoffs};
use crate::media::MediaBook;

mod changing;
mod reading;

pub use reading::shown_payload;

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
pub(super) fn changed_since(shown: u64) -> Refused {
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

/// What a revision is in the organization its artifact is shared with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InOrg {
    /// The artifact there that it is a revision of. One that is shared again is another one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artifact_id: String,
    /// Its number there.
    pub revision: u64,
    /// Who made it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The agent that made it for them, by the name it had there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
}

/// What an artifact was at one point, without the bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    /// 1, 2, 3… of this artifact.
    pub number: u64,
    /// What it was shown as, where that is another kind than the artifact's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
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
    /// What it is in the organization, where it is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<InOrg>,
    /// Others in the organization had a part in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub others: bool,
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

    /// What it said, with the payload it kept, as a revision of this artifact.
    fn says(&self, of: &Artifact, payload: Map<String, Value>) -> Says {
        Says {
            kind: self.kind.clone().unwrap_or_else(|| of.kind.clone()),
            title: self.title.clone(),
            summary: self.summary.clone(),
            version_label: self.version_label.clone(),
            payload,
            page: self.page.clone(),
        }
    }

    /// What a list shows of it, among the revisions of this artifact.
    fn row(&self, of: &Artifact) -> Value {
        let shared = of.org_sync.as_ref().map(|link| &link["org_artifact_id"]);
        let mut row = json!({
            "type": self.kind.as_ref().unwrap_or(&of.kind),
            "version": self.shown_version(),
            "title": self.title,
            "summary": self.summary,
            "created_at": self.created_at,
            "revision": self.number,
            "version_label": Some(&self.version_label).filter(|label| !label.is_empty()),
            "author": self.author,
            "restored_from": self.restored_from,
            "size": self.body.size + self.page.as_ref().map_or(0, |page| page.bytes),
        });
        if let Some(org) = &self.org {
            row["updated_by"] = json!(org.user_id);
            row["updated_by_name"] = json!(org.name);
            row["updated_by_agent"] = json!(org.agent);
        }
        if let Some(shared) = shared {
            match self.org.as_ref().filter(|org| *shared == org.artifact_id) {
                Some(org) => row["org_revision"] = json!(org.revision),
                None => row["local_only"] = json!(true),
            }
        }
        if self.others {
            row["others"] = json!(true);
        }
        row
    }

    /// What an agent is told of one that others had a part in: that it is there.
    fn closed(&self) -> Value {
        json!({
            "version": self.number.to_string(),
            "title": "",
            "summary": "",
            "created_at": self.created_at,
            "revision": self.number,
            "version_label": null,
            "author": Author::Unknown,
            "restored_from": null,
            "others": true,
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

impl Past<'_> {
    /// Whether it is told to an agent, and no more than that.
    fn is_closed_to(&self, side: Side) -> bool {
        self.revision.others && side != Side::Owner
    }

    /// What a client that knows no numbers names it by.
    fn is_called(&self, version: &str, side: Side) -> bool {
        match self.is_closed_to(side) {
            true => self.revision.number.to_string() == version,
            false => self.revision.shown_version() == version,
        }
    }

    fn row(&self, side: Side, of: &Artifact) -> Value {
        match self.is_closed_to(side) {
            true => self.revision.closed(),
            false => self.revision.row(of),
        }
    }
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
        Value::Array(items) => items
            .iter()
            .for_each(|item| files_named(item, known, found)),
        Value::Object(fields) => fields
            .values()
            .for_each(|item| files_named(item, known, found)),
        _ => {}
    }
}

/// What finds the files a payload and its page name ([`files_of`]).
pub(super) type NamesFiles<'a> = dyn Fn(&Map<String, Value>, Option<&Page>) -> Vec<String> + 'a;

/// The published files a payload and its page name, by id.
pub(super) fn files_of(
    payload: &Map<String, Value>,
    page: Option<&str>,
    published: &MediaBook,
) -> Vec<String> {
    let known = |id: &str| published.get(id).is_some();
    let mut found = BTreeSet::new();
    for value in payload.values() {
        files_named(value, &known, &mut found);
    }
    if let Some(page) = page {
        files_in(page, &known, &mut found);
    }
    found.into_iter().collect()
}

fn files_in(text: &str, known: &dyn Fn(&str) -> bool, found: &mut BTreeSet<String>) {
    const LONGEST: usize = 180;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    for lead in ["/media/", "clarp-media://asset/"] {
        for (at, _) in text.match_indices(lead) {
            if is_of_an_organization(&text[..at]) {
                continue;
            }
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

/// Whether what stands before `/media/…` makes it the address of a file of an organization's
/// artifact (`/orgs/<organization>/artifacts/<artifact>/media/…`): that is none of this Host's.
fn is_of_an_organization(before: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-:".contains(c);
    let part = |text: &str| {
        text.rfind('/')
            .filter(|at| text[at + 1..].chars().all(plain))
    };
    part(before)
        .map(|at| &before[..at])
        .and_then(|before| before.strip_suffix("/artifacts"))
        .and_then(|before| part(before).map(|at| &before[..at]))
        .is_some_and(|before| before.ends_with("/orgs"))
}

/// The name of a version as it is kept: one short line, or none.
pub fn label(given: &Value) -> Result<String, Refused> {
    let bad = |message| Refused {
        why: Why::BadRequest,
        message,
    };
    let text = match given {
        Value::Null => "",
        Value::String(text) => text.as_str(),
        _ => return Err(bad("version_label must be text".to_owned())),
    };
    let text = clarp_speech::markup::strip_hidden_blocks(text);
    let text = text.trim();
    if text.chars().any(char::is_control) || text.chars().count() > LABEL_MOST {
        return Err(bad(format!(
            "version_label must be one line of at most {LABEL_MOST} characters"
        )));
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
    pub fn says(&self, other: &Self, data: bool) -> bool {
        self.kind == other.kind
            && self.title == other.title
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
    pub(super) fn as_revision(
        &self,
        number: u64,
        made: &Change<'_>,
        files: Vec<String>,
    ) -> (Revision, Vec<u8>) {
        let body = written(&self.payload);
        let revision = Revision {
            number,
            kind: None,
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
            org: None,
            others: false,
        };
        (revision, body)
    }
}

/// The revision an older Host kept in the artifact's row, by the number it has in its order.
fn of_older(number: u64, kept: &reports::Revision) -> Revision {
    Revision {
        number,
        kind: None,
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
        org: None,
        others: false,
    }
}
