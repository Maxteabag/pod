//! Who can read an artifact, asked and changed where that is decided: by the
//! organization that has it, or by one's own Host, which shares its artifact
//! and keeps both the same. Whoever shows it asks the same of both.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use clarp_core::json::Object;
use clarp_core::org_client::{ArtifactRole, Audience, OrgFailure, OrgKey, Sharing, SharingChange, parse_sharing, sharing_after_conflict};
use clarp_core::own_choices::{Choices, Matter};
use clarp_core::own_sharing::{OwnShare, ShareRequest, TakenOut};
use reqwest::Method;
use serde_json::Value;

use crate::org::OrgHttpClient;
use crate::{HostRefusal, OwnHost};

/// So often an end is asked for again when somebody changed who can read it
/// just then.
const TRIES: usize = 3;

/// An answer that is on its way.
pub type Soon<'a, T> = Pin<Box<dyn Future<Output = Result<T, SharingProblem>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharingProblem {
    /// The organization did not answer, so it can be asked again.
    Unreachable,
    /// One's own computer did not answer.
    Away,
    /// Somebody else changed who can read it first. This is how it is now.
    Outrun(Box<Sharing>),
    /// The person may not read the artifact any more, or it is gone.
    Closed,
    /// The organization knows nothing of sharing with chosen people yet.
    Outdated,
    /// There is a newer version than the one the person looked at.
    Newer,
    /// Why, in words.
    Said(String),
}

/// What became of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shared {
    /// Who can read it now. None where nobody could say so.
    pub sharing: Option<Sharing>,
    /// It is still on its way to the organization, and nobody can read it yet.
    pub waits: bool,
    /// What others are not shown of it.
    pub taken_out: TakenOut,
}

/// How it ended that others can read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Nobody else can read it any more.
    Now,
    /// It is still shared, and ends when its organization is reached.
    Later,
    /// Nobody could read it yet, and nobody will.
    Unsent,
}

/// Where it is decided who can read one artifact.
pub trait SharingSource: Send + Sync {
    /// Who can read it. None: nobody else so far.
    fn read(&self) -> Soon<'_, Option<Sharing>>;

    /// Lets exactly these people read it.
    fn write<'a>(&'a self, change: &'a SharingChange) -> Soon<'a, Shared>;

    /// Lets nobody else read it, whoever else changed that meanwhile.
    fn stop(&self) -> Soon<'_, Ended>;

    /// The same, where whoever decides it is told whether an agent asks. None
    /// where the way to them says so already.
    fn asked_by(&self, _agent: bool) -> Option<Arc<dyn SharingSource>> {
        None
    }
}

/// Why it was not done. Nobody who may not manage it is told that it is over:
/// that has a code of its own.
fn problem(failure: OrgFailure) -> SharingProblem {
    if let Some(now) = sharing_after_conflict(&failure) {
        return SharingProblem::Outrun(Box::new(now));
    }
    match failure {
        failure if failure.closes_artifact() => SharingProblem::Closed,
        failure if failure.is("org_server_outdated") => SharingProblem::Outdated,
        failure if failure.passes() => SharingProblem::Unreachable,
        failure => SharingProblem::Said(failure.sentence()),
    }
}

/// An artifact that only an organization has.
pub struct OrganizationSharing {
    client: OrgHttpClient,
    id: String,
}

impl OrganizationSharing {
    pub fn new(client: OrgHttpClient, id: &str) -> Self {
        Self { client, id: id.to_owned() }
    }

    async fn put(&self, change: &SharingChange) -> Result<Sharing, SharingProblem> {
        self.client.share_artifact(&self.id, change).await.map_err(problem)
    }
}

impl SharingSource for OrganizationSharing {
    fn read(&self) -> Soon<'_, Option<Sharing>> {
        Box::pin(async move { self.client.artifact_sharing(&self.id).await.map(Some).map_err(problem) })
    }

    fn write<'a>(&'a self, change: &'a SharingChange) -> Soon<'a, Shared> {
        Box::pin(async move { Ok(Shared { sharing: Some(self.put(change).await?), ..Shared::default() }) })
    }

    fn stop(&self) -> Soon<'_, Ended> {
        Box::pin(async move {
            let mut now = Box::new(self.client.artifact_sharing(&self.id).await.map_err(problem)?);
            for _ in 0..TRIES {
                let nobody = SharingChange {
                    audience: Audience::Named,
                    audience_role: ArtifactRole::View,
                    readers: Vec::new(),
                    expected: now.revision,
                };
                match self.put(&nobody).await {
                    Err(SharingProblem::Outrun(since)) => now = since,
                    ended => return ended.map(|_| Ended::Now),
                }
            }
            Err(SharingProblem::Outrun(now))
        })
    }
}

/// Something that lies in a chat of two people, of which others get a copy.
/// The chat stays closed to them, and the copy is an artifact of its own.
pub struct ChatCopy {
    client: OrgHttpClient,
    id: String,
    /// The version the person looked at.
    seen: u64,
    turn: String,
}

impl ChatCopy {
    /// `turn`: new for each copy, and the same when it has to be asked for
    /// again. It is made once.
    pub fn new(client: OrgHttpClient, id: &str, seen: u64, turn: &str) -> Self {
        Self { client, id: id.to_owned(), seen, turn: turn.to_owned() }
    }
}

impl SharingSource for ChatCopy {
    /// Nobody reads a copy that is not made yet.
    fn read(&self) -> Soon<'_, Option<Sharing>> {
        Box::pin(async { Ok(None) })
    }

    fn write<'a>(&'a self, change: &'a SharingChange) -> Soon<'a, Shared> {
        Box::pin(async move {
            let made = self.client.copy_artifact(&self.id, change, self.seen, &self.turn).await;
            let made = made.map_err(|failure| if failure.is("revision_conflict") { SharingProblem::Newer } else { problem(failure) })?;
            Ok(Shared { sharing: Sharing::of(&made), ..Shared::default() })
        })
    }

    fn stop(&self) -> Soon<'_, Ended> {
        Box::pin(async { Ok(Ended::Unsent) })
    }
}

/// An artifact that one's own Host has, for the organization it is shared
/// with or is to be.
pub struct OwnSharing {
    host: OwnHost,
    id: String,
    org: OrgKey,
    /// What the organization calls it. Nothing as long as it does not have it.
    there: OnceLock<String>,
}

impl OwnSharing {
    /// `there`: what the organization calls it. Empty while nobody else can
    /// read it.
    pub fn new(host: OwnHost, id: &str, org: &OrgKey, there: &str) -> Self {
        let named = Some(there.to_owned()).filter(|there| !there.is_empty());
        Self { host, id: id.to_owned(), org: org.clone(), there: named.map_or_else(OnceLock::new, OnceLock::from) }
    }

    async fn ask(&self, asked: ShareRequest) -> Result<Object, OrgFailure> {
        self.host.share(asked).await
    }

    /// Who can read what the organization calls `there`.
    async fn now(&self, there: &str) -> Result<Sharing, SharingProblem> {
        let answer = self.ask(ShareRequest::read(&self.org, there)).await.map_err(own_problem)?;
        parse_sharing(&answer).ok_or(SharingProblem::Unreachable)
    }
}

impl OwnHost {
    /// A Host refuses with the codes of an organization, and with some of its
    /// own. Its message is for a terminal, so the code is what is told.
    pub(crate) async fn share(&self, asked: ShareRequest) -> Result<Object, OrgFailure> {
        let method = Method::from_bytes(asked.method().as_bytes()).unwrap_or(Method::GET);
        self.ask(method, asked.path(), asked.body()).await.map_err(|refusal| match refusal {
            HostRefusal::Said { status, answer, .. } => OrgFailure::read(status, &Value::Object(answer).to_string()),
            HostRefusal::Unreachable => OrgFailure::Unreachable,
        })
    }

    /// What it does in an organization, and who decides it.
    pub async fn choices(&self, org: &OrgKey) -> Result<Choices, OrgFailure> {
        self.share(ShareRequest::choices(org)).await.map(|answer| Choices::read(&answer))
    }

    /// Has it do something there, or stop it. Answers what it does then.
    pub async fn choose(&self, org: &OrgKey, matter: Matter, on: bool) -> Result<Choices, OrgFailure> {
        self.share(ShareRequest::choose(org, matter, on)).await.map(|answer| Choices::read(&answer))
    }
}

/// Without an answer, or a pairing, it is the computer that is away. What its
/// organization could not be asked it says itself.
fn own_problem(failure: OrgFailure) -> SharingProblem {
    if matches!(failure, OrgFailure::Unreachable | OrgFailure::SignedOut) { SharingProblem::Away } else { problem(failure) }
}

impl SharingSource for OwnSharing {
    fn read(&self) -> Soon<'_, Option<Sharing>> {
        Box::pin(async move {
            let Some(there) = self.there.get() else { return Ok(None) };
            self.now(there).await.map(Some)
        })
    }

    fn write<'a>(&'a self, change: &'a SharingChange) -> Soon<'a, Shared> {
        Box::pin(async move {
            if let Some(there) = self.there.get() {
                let answer = self.ask(ShareRequest::change(&self.org, there, change)).await.map_err(own_problem)?;
                let sharing = answer.get("sharing").and_then(Value::as_object).and_then(parse_sharing);
                return Ok(Shared { sharing, ..Shared::default() });
            }
            let answer = self.ask(ShareRequest::begin(&self.id, &self.org, change)).await.map_err(own_problem)?;
            let taken_out = TakenOut::read(answer.get("taken_out").unwrap_or(&Value::Null));
            // Without a name there, the organization does not have it yet.
            let named = OwnShare::of(&Value::Object(answer)).map(|share| share.artifact_id).filter(|there| !there.is_empty());
            let Some(there) = named else { return Ok(Shared { taken_out, waits: true, ..Shared::default() }) };
            let sharing = self.now(self.there.get_or_init(|| there)).await.ok();
            Ok(Shared { sharing, taken_out, waits: false })
        })
    }

    fn stop(&self) -> Soon<'_, Ended> {
        Box::pin(async move {
            // What the organization never had nobody has read.
            let gone = if self.there.get().is_some() { Ended::Now } else { Ended::Unsent };
            match self.ask(ShareRequest::stop(&self.id, &self.org)).await {
                Ok(answer) => Ok(match OwnShare::of(&Value::Object(answer)) {
                    Some(share) if !share.artifact_id.is_empty() => Ended::Later,
                    _ => gone,
                }),
                Err(failure) if failure.is("not_shared") => Ok(gone),
                Err(failure) => Err(own_problem(failure)),
            }
        })
    }

    fn asked_by(&self, agent: bool) -> Option<Arc<dyn SharingSource>> {
        let (host, there) = (self.host.for_agent(agent), self.there.clone());
        Some(Arc::new(Self { host, id: self.id.clone(), org: self.org.clone(), there }))
    }
}
