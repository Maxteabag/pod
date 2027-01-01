//! What an artifact was before, read where it is kept: on one's own Host, or
//! by an organization. Whoever shows it, brings a version back or writes a
//! new one asks the same of both.

use std::future::Future;
use std::pin::Pin;

use clarp_core::chat_key::UserId;
use clarp_core::endpoint::percent_encode_segment;
use clarp_core::json::Object;
use clarp_core::org_client::{ArtifactEdit, OrgFailure, artifact_row};
use clarp_core::own_sharing::{OwnShare, ShareRequest, ShareState};
use clarp_core::versions::{VersionPage, row_of_host};
use reqwest::Method;
use serde_json::{Value, json};

use crate::org::OrgHttpClient;
use crate::{HostRefusal, OwnHost, sharing};

/// How many versions are read at a time.
const PAGE: u32 = 50;

/// An answer that is on its way.
pub type Soon<'a, T> = Pin<Box<dyn Future<Output = Result<T, HistoryProblem>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryProblem {
    /// Nobody answered, so it can be asked again.
    Unreachable,
    /// Somebody else made this version first. `places`: what both changed,
    /// where the two could not be put together.
    Outrun { current: u64, places: Vec<String> },
    /// Whoever keeps the artifact does not have that version.
    Lost,
    /// The person may not read the artifact any more, or it is gone.
    Closed,
    /// Why, in words.
    Said(String),
}

/// What became of bringing a version back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// The version that counts now.
    pub current: u64,
    /// False where the artifact said the same already.
    pub changed: bool,
}

/// What became of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub current: u64,
    /// The two versions it was put together from, where somebody else had
    /// changed it meanwhile: the one it was made from, and theirs.
    pub merged_from: Vec<u64>,
}

/// It was said which of two texts stands that were written at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    /// It stands here, and others read it later.
    pub waits: bool,
}

/// Where one artifact is kept, with everything it was.
pub trait HistorySource: Send + Sync {
    /// The newest versions, or those that are older than the `known` ones.
    fn versions<'a>(&'a self, known: Option<&'a VersionPage>) -> Soon<'a, VersionPage>;

    /// The whole artifact as it was then, as the row that the window calls
    /// `name`.
    fn version<'a>(&'a self, number: u64, name: &'a str) -> Soon<'a, Value>;

    /// Makes an earlier version the next one. `expected`: the one that the
    /// person saw as the current one.
    fn restore(&self, number: u64, expected: u64) -> Soon<'_, Restored>;

    /// Makes a new version of what the person wrote.
    fn save<'a>(&'a self, edit: &'a ArtifactEdit) -> Soon<'a, Saved>;

    /// Lets one of two texts stand that were written at once: what one's own
    /// computer has, or what others read. Only such a computer has both.
    fn decide(&self, _mine: bool) -> Soon<'_, Decided> {
        Box::pin(async { Err(HistoryProblem::Lost) })
    }
}

/// An artifact that an organization keeps.
pub struct SharedHistory {
    client: OrgHttpClient,
    me: UserId,
    id: String,
}

impl SharedHistory {
    pub fn new(client: OrgHttpClient, me: UserId, id: &str) -> Self {
        Self { client, me, id: id.to_owned() }
    }
}

/// Why something could not be read.
fn unread(failure: OrgFailure) -> HistoryProblem {
    if failure.closes_artifact() { HistoryProblem::Closed } else { undone(failure) }
}

/// Why something could not be changed. Whoever may not change it may still
/// read it.
fn undone(failure: OrgFailure) -> HistoryProblem {
    if let Some(conflict) = failure.conflict() {
        return HistoryProblem::Outrun { current: conflict.current, places: conflict.places };
    }
    match failure {
        failure if failure.is("revision_not_found") => HistoryProblem::Lost,
        failure if failure.is("artifact_not_found") => HistoryProblem::Closed,
        failure if failure.passes() => HistoryProblem::Unreachable,
        failure => HistoryProblem::Said(failure.sentence()),
    }
}

impl HistorySource for SharedHistory {
    fn versions<'a>(&'a self, known: Option<&'a VersionPage>) -> Soon<'a, VersionPage> {
        Box::pin(async move {
            let before = known.and_then(|known| known.versions.last()).map(|oldest| oldest.number);
            let answer = self.client.artifact_versions(&self.id, before, PAGE).await.map_err(unread)?;
            Ok(VersionPage::of_organization(&answer, &self.me))
        })
    }

    fn version<'a>(&'a self, number: u64, name: &'a str) -> Soon<'a, Value> {
        Box::pin(async move {
            let (version, text) = self.client.artifact_version_to_read(&self.id, number).await.map_err(unread)?;
            // Without its text it would look like a version that says nothing.
            text.map_err(|why| HistoryProblem::Said(why.sentence()))?;
            Ok(artifact_row(name, &version.summary, Some(&version.content)))
        })
    }

    fn restore(&self, number: u64, expected: u64) -> Soon<'_, Restored> {
        Box::pin(async move {
            let now = self.client.restore_artifact(&self.id, number, expected).await.map_err(undone)?;
            Ok(Restored { current: now.summary.revision, changed: now.summary.revision != expected })
        })
    }

    fn save<'a>(&'a self, edit: &'a ArtifactEdit) -> Soon<'a, Saved> {
        Box::pin(async move {
            let made = self.client.change_artifact(&self.id, edit).await.map_err(undone)?;
            Ok(Saved { current: made.detail.summary.revision, merged_from: made.merged_from })
        })
    }
}

/// An artifact that one's own Host keeps.
pub struct OwnHistory {
    host: OwnHost,
    id: String,
    path: String,
    /// The organization whose people read it too.
    org: Option<String>,
}

impl OwnHistory {
    pub fn new(host: OwnHost, id: &str) -> Self {
        Self { host, id: id.to_owned(), path: format!("/artifacts/{}", percent_encode_segment(id)), org: None }
    }

    pub fn shared_with(self, org_id: &str) -> Self {
        Self { org: Some(org_id.to_owned()), ..self }
    }

    async fn ask(&self, method: Method, rest: &str, body: Option<Value>) -> Result<Object, HistoryProblem> {
        self.host.ask(method, &format!("{}{rest}", self.path), body).await.map_err(refused)
    }
}

/// Why nobody could say which text stands. What its organization could not be
/// asked the computer says with a code. Without one it did not answer itself.
fn undecided(failure: OrgFailure) -> HistoryProblem {
    match &failure {
        OrgFailure::Unreachable | OrgFailure::SignedOut => HistoryProblem::Unreachable,
        OrgFailure::Refused { code, .. } if code.is_empty() => HistoryProblem::Unreachable,
        failure if failure.closes_artifact() => HistoryProblem::Closed,
        failure if failure.passes() => HistoryProblem::Said(OrgFailure::Unreachable.sentence()),
        failure => HistoryProblem::Said(failure.sentence()),
    }
}

fn number(answer: &Object, field: &str) -> u64 {
    answer.get(field).and_then(Value::as_u64).unwrap_or(0)
}

fn refused(refusal: HostRefusal) -> HistoryProblem {
    let HostRefusal::Said { status, why, answer } = refusal else { return HistoryProblem::Unreachable };
    match (status, answer.get("code").and_then(Value::as_str).unwrap_or_default()) {
        (_, "revision_conflict") => HistoryProblem::Outrun { current: number(&answer, "current_revision"), places: Vec::new() },
        (_, "revision_not_found" | "revision_not_kept") => HistoryProblem::Lost,
        // The words of an organization, for a code of its own.
        (_, code @ "revision_local_only") => {
            HistoryProblem::Said(OrgFailure::Refused { status, code: code.to_owned(), body: String::new() }.sentence())
        }
        (404, _) => HistoryProblem::Closed,
        _ => HistoryProblem::Said(why),
    }
}

impl HistorySource for OwnHistory {
    fn versions<'a>(&'a self, known: Option<&'a VersionPage>) -> Soon<'a, VersionPage> {
        Box::pin(async move {
            let offset = known.map_or(0, |known| known.versions.len());
            let answer = self.ask(Method::GET, &format!("/revisions?limit={PAGE}&offset={offset}"), None).await?;
            Ok(VersionPage::of_host(&answer))
        })
    }

    fn version<'a>(&'a self, number: u64, name: &'a str) -> Soon<'a, Value> {
        Box::pin(async move {
            let answer = self.ask(Method::GET, &format!("/revisions?revision={number}"), None).await?;
            row_of_host(name, &answer).ok_or(HistoryProblem::Unreachable)
        })
    }

    fn restore(&self, revision: u64, expected: u64) -> Soon<'_, Restored> {
        Box::pin(async move {
            let asked = json!({"revision": revision, "expected_revision": expected});
            let answer = self.ask(Method::POST, "/restore", Some(asked)).await?;
            Ok(Restored { current: number(&answer, "current_revision"), changed: answer.get("changed") != Some(&json!(false)) })
        })
    }

    fn save<'a>(&'a self, edit: &'a ArtifactEdit) -> Soon<'a, Saved> {
        Box::pin(async move {
            let mut change = json!({"expected_revision": edit.expected});
            for (field, value) in [("title", &edit.title), ("summary", &edit.summary)] {
                if let Some(value) = value {
                    change[field] = json!(value);
                }
            }
            if let Some(content) = &edit.content {
                change["payload"] = json!({"content": content});
            }
            let answer = self.ask(Method::PATCH, "", Some(change)).await?;
            Ok(Saved { current: number(&answer, "current_revision"), merged_from: Vec::new() })
        })
    }

    fn decide(&self, mine: bool) -> Soon<'_, Decided> {
        Box::pin(async move {
            let org = self.org.as_deref().ok_or(HistoryProblem::Lost)?;
            let asked = ShareRequest::decide(&self.id, org, mine);
            let answer = self.host.ask(Method::POST, asked.path(), asked.body()).await.map_err(sharing::refused);
            let state = match answer {
                Ok(answer) => OwnShare::of(&Value::Object(answer)).map(|share| share.state),
                // Nobody else reads it any more, so there is only one text.
                Err(failure) if failure.is("not_shared") => None,
                Err(failure) => return Err(undecided(failure)),
            };
            match state {
                // It is not refused while its organization is away, and nobody
                // remembers it.
                Some(ShareState::Conflict { .. }) => Err(HistoryProblem::Said(OrgFailure::Unreachable.sentence())),
                state => Ok(Decided { waits: matches!(state, Some(ShareState::Sending { .. })) }),
            }
        })
    }
}
