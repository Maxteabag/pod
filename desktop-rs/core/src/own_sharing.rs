//! An artifact of one's own computer that others can read too. Its computer
//! belongs to the organization and keeps both in step, so it is the one that
//! is asked to share it, to change who can read it and to end that.

use std::fmt;

use serde_json::{Value, json};

use crate::json::{Object, string};
use crate::org_client::{ArtifactRole, OrgKey, SharingChange, encode_segment};

/// The ability of a Host that shares with chosen people, and says how it
/// stands.
pub const FEATURE: &str = "org_artifact_refs";

/// What asks its owner something, and what the apps draw themselves. A Host
/// that says it of each artifact is asked instead.
const KEPT: [&str; 7] = ["decision", "question", "plan", "widget", "browser_handoff", "render_spec", "native_ui"];

/// Whether others could read this artifact of one's own computer at all.
pub fn can_share(row: &Value) -> bool {
    let kind = row["type"].as_str().unwrap_or_default();
    let named = row["artifact_id"].as_str().is_some_and(|id| !id.is_empty());
    named && row["can_share"].as_bool().unwrap_or(!kind.is_empty() && !KEPT.contains(&kind))
}

/// How it stands with the organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnShare {
    pub org_id: String,
    /// What it is called there. Empty while it is just being shared.
    pub artifact_id: String,
    pub role: ArtifactRole,
    pub sharing_revision: u64,
    pub state: ShareState,
    /// The last version there that both had: what was written here since began
    /// with it. 0 for none.
    pub base: u64,
    /// What its computer left out of what others read.
    pub taken_out: TakenOut,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ShareState {
    /// Everybody reads the same.
    #[default]
    Live,
    /// A change is on its way there. `failed`: a try did not get through.
    Sending { failed: bool },
    /// Somebody changed the same words there, which is their version
    /// `revision`. The person decides which of the two stays.
    Conflict { revision: u64 },
    /// It is to be shared no more, and still is.
    Stopping,
    /// The person may not read it there any more.
    Revoked,
}

impl OwnShare {
    /// Its owner took it back, and its organization, which has it, does not
    /// know yet.
    pub fn ends(&self) -> bool {
        self.state == ShareState::Stopping && !self.artifact_id.is_empty()
    }

    /// None: nobody else reads it.
    pub fn of(row: &Value) -> Option<Self> {
        let link = row["org_sync"].as_object()?;
        let org_id = string(link, "org_id");
        (!org_id.is_empty()).then(|| Self {
            org_id,
            artifact_id: string(link, "org_artifact_id"),
            // Before Hosts said so, only its owner could share an artifact.
            role: if link.contains_key("role") { ArtifactRole::read(&string(link, "role")) } else { ArtifactRole::Owner },
            sharing_revision: number(link, "sharing_revision"),
            state: state(link),
            base: part(link, "pending").map_or_else(|| number(link, "revision"), |pending| number(pending, "base_revision")),
            taken_out: TakenOut::read(&link.get("taken_out").cloned().unwrap_or_default()),
        })
    }
}

/// What becomes at its organization of an artifact that is thrown away on
/// one's own computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftThere {
    /// Nobody else had it.
    Nothing,
    /// Others were to read it no more, and that is still done.
    Goes,
    /// Whoever reads it there keeps it, as it was last.
    Stays,
}

impl LeftThere {
    pub fn of(row: &Value) -> Self {
        match OwnShare::of(row) {
            Some(share) if share.state == ShareState::Stopping || share.artifact_id.is_empty() => Self::Goes,
            Some(_) => Self::Stays,
            None => Self::Nothing,
        }
    }
}

fn number(row: &Object, name: &str) -> u64 {
    row.get(name).and_then(Value::as_u64).unwrap_or_default()
}

fn part<'a>(link: &'a Object, name: &str) -> Option<&'a Object> {
    link.get(name).and_then(Value::as_object)
}

/// A last try that failed while nothing waits says nothing to the person:
/// others read what is here.
fn state(link: &Object) -> ShareState {
    match string(link, "state").as_str() {
        "sending" => ShareState::Sending { failed: link.get("failed").is_some_and(Value::is_string) },
        "conflict" => ShareState::Conflict { revision: part(link, "conflict").map_or(0, |conflict| number(conflict, "org_revision")) },
        "stopping" => ShareState::Stopping,
        "revoked" => ShareState::Revoked,
        _ => ShareState::Live,
    }
}

/// What a computer left out of what it shares: keys, sign-ins, home folders
/// and, where the organization wants it, contact details.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenOut {
    pub count: u64,
    /// By the word its computer has for each kind, and how many of it there
    /// were where it knows.
    pub kinds: Vec<(String, Option<u64>)>,
}

impl TakenOut {
    pub fn read(told: &Value) -> Self {
        let empty = Object::new();
        let told = told.as_object().unwrap_or(&empty);
        let each = part(told, "by_kind");
        let kinds = told.get("kinds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
        Self {
            count: number(told, "count"),
            kinds: kinds.map(|kind| (kind.to_owned(), each.and_then(|each| each.get(kind)).and_then(Value::as_u64))).collect(),
        }
    }

    pub fn is_nothing(&self) -> bool {
        self.count == 0
    }
}

/// What one's own computer is asked about sharing. It has to hear the names of
/// those who are chosen: it writes them down at the organization.
#[derive(Clone, PartialEq, Eq)]
pub struct ShareRequest {
    method: &'static str,
    path: String,
    body: Option<Value>,
}

impl ShareRequest {
    pub(crate) fn new(method: &'static str, path: String, body: Option<Value>) -> Self {
        Self { method, path, body }
    }

    /// Shares artifact `id`, which nobody else could read so far. What its
    /// agent changes later goes there by itself.
    pub fn begin(id: &str, org: &OrgKey, change: &SharingChange) -> Self {
        let mut fields = change.fields();
        fields.insert("org_id".into(), json!(org.org_id));
        fields.insert("auto_push".into(), json!(true));
        Self::post(id, "share-to-org", Value::Object(fields))
    }

    /// Who can read what the organization calls `artifact_id`.
    pub fn read(org: &OrgKey, artifact_id: &str) -> Self {
        Self::new("GET", sharing_of(org, artifact_id), None)
    }

    pub fn change(org: &OrgKey, artifact_id: &str, change: &SharingChange) -> Self {
        Self::new("PUT", sharing_of(org, artifact_id), Some(change.body()))
    }

    /// Nobody else is to read artifact `id` any more.
    pub fn stop(id: &str, org: &OrgKey) -> Self {
        Self::post(id, "org-sync", json!({"org_id": org.org_id, "stop": true}))
    }

    /// Two people changed the same words: one's own stand, or the others'.
    pub fn decide(id: &str, org_id: &str, mine: bool) -> Self {
        Self::post(id, "org-sync", json!({"org_id": org_id, if mine { "over" } else { "theirs" }: true}))
    }

    fn post(id: &str, what: &str, body: Value) -> Self {
        Self::new("POST", format!("/artifacts/{}/{what}", encode_segment(id)), Some(body))
    }

    pub fn method(&self) -> &'static str {
        self.method
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn body(&self) -> Option<Value> {
        self.body.clone()
    }
}

fn sharing_of(org: &OrgKey, artifact_id: &str) -> String {
    format!("/orgs/{}/artifacts/{}/sharing", encode_segment(&org.org_id), encode_segment(artifact_id))
}

impl fmt::Debug for ShareRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareRequest").finish_non_exhaustive()
    }
}
