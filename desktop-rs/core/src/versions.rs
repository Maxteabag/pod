//! The versions an artifact had. One's own computer keeps them for its
//! artifacts, and an organization for what is shared there. Whoever shows
//! them sees no difference.

use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::endpoint::percent_encode_segment;
use crate::json::{Object, array, boolean, integer, string};

/// Who made a version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Author {
    /// Nobody can say.
    #[default]
    Unknown,
    /// The person at this computer.
    Me,
    /// Somebody else in the organization.
    Member(String),
    /// An agent, and whose it is. One without an owner works for the person at
    /// this computer. That it wrote this is its owner's word.
    Agent { name: String, owner: Option<String> },
}

impl Author {
    fn agent(name: &str, owner: Option<String>) -> Option<Self> {
        let name = name.trim();
        (!name.is_empty()).then(|| Self::Agent { name: name.to_owned(), owner })
    }

    fn member(name: &str) -> Self {
        let name = name.trim();
        if name.is_empty() { Self::Unknown } else { Self::Member(name.to_owned()) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Version {
    /// 1, 2, 3… of this artifact.
    pub number: u64,
    /// What its maker called it, as "v2".
    pub label: String,
    pub title: String,
    pub summary: String,
    pub at_ms: i64,
    pub author: Author,
    /// The member of the organization who made it, or whose agent did.
    pub by: Option<UserId>,
    /// The version it brought back.
    pub restored_from: Option<u64>,
    /// An organization has the artifact, and does not have this version.
    pub only_here: bool,
}

/// Some of an artifact's versions, the newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionPage {
    pub versions: Vec<Version>,
    /// The one that counts now. 0 where the answer does not say.
    pub current: u64,
    /// There are older ones.
    pub more: bool,
}

fn number(row: &Object, key: &str) -> u64 {
    integer(row, key).try_into().unwrap_or(0)
}

/// The version that a row of one's own computer is of, where others may have
/// had a part in it. They change what is there already, so they had none in
/// the first. A computer that keeps no versions takes in nothing of theirs.
pub fn later_version(row: &Value) -> Option<u64> {
    row["history_revision"].as_u64().filter(|number| *number > 1)
}

/// Where one's own computer has one version of an artifact, with what it holds.
pub fn version_path(artifact_id: &str, number: u64) -> String {
    format!("/artifacts/{}/revisions?revision={number}", percent_encode_segment(artifact_id))
}

/// `GET /artifacts/{id}/revisions?revision=N` of one's own computer, as the row
/// that a window calls `name`: the artifact as it was then, to be looked at.
/// What it asked its owner is not asked again. `others` in it: somebody else
/// had a part in what it says.
pub fn row_of_host(name: &str, answer: &Object) -> Option<Value> {
    let version = answer.get("revision")?.as_object()?;
    let number = Some(number(version, "revision")).filter(|number| *number > 0)?;
    // What it holds stands beside who it is, and never in its place.
    let mut row = version.get("payload").and_then(Value::as_object).cloned().unwrap_or_default();
    row.remove("org_sync");
    for field in ["type", "title", "summary", "version_label"] {
        row.insert(field.into(), json!(string(version, field)));
    }
    let at = integer(version, "created_at");
    let kind = string(version, "type");
    for (field, value) in [
        ("artifact_id", json!(name)),
        ("session", json!(name)),
        ("history_revision", json!(number)),
        ("created_at", json!(at)),
        ("updated_at", json!(at)),
        ("status", json!("ready")),
        ("read_only", json!(true)),
        ("others", json!(boolean(version, "others"))),
    ] {
        if field != "read_only" || kind == "html_form" {
            row.insert(field.into(), value);
        }
    }
    Some(Value::Object(row))
}

/// The version a version brought back.
pub(crate) fn restored_from(row: &Object) -> Option<u64> {
    Some(number(row, "restored_from")).filter(|number| *number > 0)
}

impl VersionPage {
    /// `GET /v1/artifacts/{id}/revisions`, as somebody signed in as `me` is
    /// told it.
    pub fn of_organization(answer: &Object, me: &UserId) -> Self {
        Self::read(answer, |row| {
            let mine = UserId::new(&string(row, "updated_by")).as_ref() == Some(me);
            let name = string(row, "updated_by_name");
            Author::agent(&string(row, "updated_by_agent"), (!mine).then(|| name.clone()))
                .unwrap_or_else(|| if mine { Author::Me } else { Author::member(&name) })
        })
    }

    /// `GET /artifacts/{id}/revisions` of one's own computer. What came from
    /// an organization names who made it there.
    pub fn of_host(answer: &Object) -> Self {
        Self::read(answer, |row| {
            let author = string(row, "author");
            if let Some(agent) = author.strip_prefix("agent:").and_then(|name| Author::agent(name, None)) {
                return agent;
            }
            if author == "human" {
                return Author::Me;
            }
            let name = string(row, "updated_by_name");
            Author::agent(&string(row, "updated_by_agent"), Some(name.clone())).unwrap_or_else(|| Author::member(&name))
        })
    }

    fn read(answer: &Object, author: impl Fn(&Object) -> Author) -> Self {
        let version = |row: &Object| Version {
            number: number(row, "revision"),
            label: string(row, "version_label"),
            title: string(row, "title"),
            summary: string(row, "summary"),
            at_ms: integer(row, if row.contains_key("updated_at") { "updated_at" } else { "created_at" }),
            author: author(row),
            by: UserId::new(&string(row, "updated_by")),
            restored_from: restored_from(row),
            only_here: boolean(row, "local_only"),
        };
        let mut versions: Vec<Version> = array(answer, "revisions").iter().filter_map(|row| Some(version(row.as_object()?))).collect();
        versions.retain(|version| version.number > 0);
        versions.sort_by_key(|version| std::cmp::Reverse(version.number));
        Self { versions, current: number(answer, "current_revision"), more: boolean(answer, "has_more") }
    }

    /// Takes another page of the same artifact: older ones, or the newest read
    /// again. Where versions between the two are unknown, only the newer page
    /// stays, so that no gap looks like a history.
    pub fn join(&mut self, page: Self) {
        let ends = |page: &Self| Some((page.versions.first()?.number, page.versions.last()?.number));
        self.current = self.current.max(page.current);
        let (Some((top, bottom)), Some((new_top, new_bottom))) = (ends(self), ends(&page)) else {
            if self.versions.is_empty() {
                (self.versions, self.more) = (page.versions, page.more);
            } else if !page.more {
                // Nothing is older than what is known.
                self.more = false;
            }
            return;
        };
        if new_bottom > top + 1 {
            (self.versions, self.more) = (page.versions, page.more);
            return;
        }
        if new_bottom < bottom {
            self.more = page.more;
        }
        // Numbers may be missing within a page, and never between two that touch.
        if new_top <= top || new_bottom <= top + 1 {
            self.versions.retain(|known| !page.versions.iter().any(|new| new.number == known.number));
            self.versions.extend(page.versions);
            self.versions.sort_by_key(|version| std::cmp::Reverse(version.number));
        }
    }

    pub fn version(&self, number: u64) -> Option<&Version> {
        self.versions.iter().find(|version| version.number == number)
    }
}
