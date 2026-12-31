//! Artifacts of this computer that an organization has too.
//!
//! The organization's record of an artifact is the one that counts. What is shown here is one of
//! its revisions, with the owner's own words where the others have a mark, and at most one change
//! that is not there yet. How the two stand is written on the artifact ([`clarp_org::OrgLink`]).
//! What brings them together again is [`settle`], and it is arithmetic: nothing that somebody
//! there wrote is given to an agent here, and none is asked what to make of it.

mod access;
mod begin;
mod by_hand;
mod cards;
mod incoming;
mod meant;
mod media;
mod names;
mod news;
mod outgoing;
mod routes;
mod serve;
mod settle;
mod sharing;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
mod unshare;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use clarp_kernel::artifacts::Artifact;
use clarp_org::{LinkState, OrgLink};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub(super) use access::Shelf;
pub(crate) use by_hand::{change, restore, share};
pub(crate) use cards::approved;
pub(super) use routes::routes;
pub(crate) use serve::SAID_TO_BE;
use settle::{Asking, Work};

use super::server::OrgRefusal;
use super::who::Asker;
use crate::bound_privacy::{OTHER_ORG, Reader, may_read};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::library;

/// How long one that could not be looked at waits until it is tried again: at first, and at most.
const AGAIN_FIRST: Duration = Duration::from_secs(5);
const AGAIN_MOST: Duration = Duration::from_secs(120);
/// It is to be looked at there, whatever revision it has.
const ANY: u64 = u64::MAX;

/// The artifacts that are shared, as they are kept up to date.
#[derive(Default)]
pub(crate) struct Desk {
    /// One change of one artifact's sharing at a time.
    one: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Those being looked at by themselves now, and whether there is more to do meanwhile.
    busy: Mutex<HashMap<String, bool>>,
    /// What was heard of one there and not looked at yet: the revision it has.
    heard: Mutex<HashMap<String, u64>>,
    /// Where an agent's thread says which of its shared artifacts changed.
    news: OnceLock<UnboundedSender<String>>,
    /// One change of what is known of the organizations' files at a time.
    files: Arc<Mutex<()>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    /// A shared artifact says something else than before.
    pub(crate) fn changed(&self, artifact_id: &str) {
        if let Some(news) = self.news.get() {
            let _ = news.send(artifact_id.to_string());
        }
    }

    /// An artifact has this revision there now, or something about it is another than before.
    pub(super) fn hears(&self, artifact_id: &str, revision: u64) {
        self.heard_again(artifact_id, revision);
        self.changed(artifact_id);
    }

    fn heard_again(&self, artifact_id: &str, revision: u64) {
        let mut heard = held(&self.heard);
        let known = heard.entry(artifact_id.to_string()).or_default();
        *known = revision.max(*known);
    }

    fn takes_heard(&self, artifact_id: &str) -> Option<u64> {
        held(&self.heard).remove(artifact_id)
    }

    fn one(&self, artifact_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut one = held(&self.one);
        // Whoever holds or waits for a lock has it too.
        one.retain(|_, lock| Arc::strong_count(lock) > 1);
        one.entry(artifact_id.to_string()).or_default().clone()
    }

    /// Whether this one has to be looked at from here on by whoever asks. Where somebody does
    /// already, they go on once more.
    fn begins(&self, artifact_id: &str) -> bool {
        let mut busy = held(&self.busy);
        match busy.get_mut(artifact_id) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                busy.insert(artifact_id.to_string(), false);
                true
            }
        }
    }

    /// Whether it has to be looked at once more; it is over where it has not.
    fn goes_on(&self, artifact_id: &str, must: bool) -> bool {
        let mut busy = held(&self.busy);
        let on = must || busy.get(artifact_id) == Some(&true);
        if on {
            busy.insert(artifact_id.to_string(), false);
        } else {
            busy.remove(artifact_id);
        }
        on
    }
}

// ---- on its own --------------------------------------------------------------------------------

/// Keeps shared artifacts up to date for as long as the Host runs, with what changed while it did
/// not as well.
pub fn start(app: &App) {
    let (news, mut told) = unbounded_channel();
    if app.org.desk().news.set(news).is_err() {
        return;
    }
    for folder in app.org.all().iter().filter_map(|org| app.org.folder(&org.org_id())) {
        media::sweep(&folder);
    }
    look(app, |_| true);
    let app = app.clone();
    tokio::spawn(async move {
        while let Some(artifact_id) = told.recv().await {
            if app.org.desk().begins(&artifact_id) {
                let app = app.clone();
                tokio::spawn(async move { keep_up(&app, &artifact_id).await });
            }
        }
    });
}

/// Every artifact of this computer that is shared, with where.
pub(super) fn links(app: &App) -> Vec<(String, OrgLink)> {
    let mut found = Vec::new();
    for member in &app.fleet.directory().members {
        let view = member.agent.view();
        let links = view.books.artifacts.artifacts().filter_map(|artifact| {
            Some((artifact.artifact_id.clone(), link_of(artifact)?))
        });
        found.extend(links);
    }
    found
}

/// Looks at every artifact shared with an organization `which` names.
pub(super) fn look(app: &App, which: impl Fn(&str) -> bool) {
    for (artifact_id, link) in links(app) {
        if which(&link.org_id) {
            app.org.desk().hears(&artifact_id, ANY);
        }
    }
}

async fn keep_up(app: &App, artifact_id: &str) {
    let desk = app.org.desk();
    let mut wait = AGAIN_FIRST;
    loop {
        let heard = desk.takes_heard(artifact_id);
        let done = by_itself(app, artifact_id, heard).await;
        let again = done.is_err_and(|why| why.passing());
        if again {
            if let Some(heard) = heard {
                desk.heard_again(artifact_id, heard);
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(AGAIN_MOST);
        }
        if !desk.goes_on(artifact_id, again) {
            return;
        }
    }
}

/// Brings an artifact and the organization's record of it together, where there is a reason to:
/// something waits here, or something was heard from there. The server is asked for no other.
async fn by_itself(app: &App, artifact_id: &str, heard: Option<u64>) -> Result<(), OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let Some(shared) = Shared::find(app, artifact_id) else {
        return Ok(());
    };
    let Some(link) = shared.link() else {
        return Ok(());
    };
    // Where the two did not go together, what was written here since may go together with theirs.
    let waits = link.waits() || matches!(link.state, LinkState::Conflict(..));
    if !waits && heard.is_none_or(|heard| heard != ANY && heard <= link.revision) {
        return Ok(());
    }
    let work = shared.work(app);
    let settled = work.on_its_own(one, |work| work.settle(Asking::Itself));
    settled.await.map(|_| ())
}

// ---- one artifact ------------------------------------------------------------------------------

/// An artifact here, and whose it is.
struct Shared {
    member: Arc<Member>,
    artifact: Artifact,
}

/// Where an artifact is shared, as it says itself.
fn link_of(artifact: &Artifact) -> Option<OrgLink> {
    serde_json::from_value(artifact.org_sync.clone()?).ok()
}

fn no_such_artifact() -> OrgRefusal {
    OrgRefusal::new(404, "artifact_not_found", "There is no such artifact here.")
}

/// Whether an artifact of this agent would cross from one organization into another.
fn crosses(record: &AgentRecord, org_id: &str) -> Option<OrgRefusal> {
    let other = record.org_id.as_deref().is_some_and(|of| of != org_id);
    let why = "This artifact is from an agent that works for another organization, and stays with \
               it.";
    other.then(|| OrgRefusal::new(403, OTHER_ORG, why))
}

impl Shared {
    fn find(app: &App, artifact_id: &str) -> Option<Self> {
        let member = library::holder_of(app, artifact_id)?;
        let view = member.agent.view();
        let artifact = view.books.artifacts.get(artifact_id).cloned()?;
        Some(Self { member, artifact })
    }

    fn link(&self) -> Option<OrgLink> {
        link_of(&self.artifact)
    }

    fn work(&self, app: &App) -> Work {
        Work {
            app: app.clone(),
            runtime: tokio::runtime::Handle::current(),
            holder: self.member.clone(),
            artifact_id: self.artifact.artifact_id.clone(),
        }
    }

    /// Whether this one may have it sent there. What an agent with a provider of its own says is
    /// kept to that provider: only the owner in person has it leave.
    fn may(&self, asker: &Asker, org_id: &str) -> Result<(), OrgRefusal> {
        let record = &self.member.record;
        if let Some(refused) = crosses(record, org_id) {
            return Err(refused);
        }
        if record.bound() && asker.0 != Reader::Owner {
            let why = format!(
                "{} works with a model provider of its own: only the owner in person shares what \
                 it made.",
                record.persona
            );
            return Err(OrgRefusal::new(403, "owner_only", why));
        }
        // Whoever may not read it does not have it sent. The guard at the routes refuses that
        // before it comes this far; nothing leaves by a way that leads past the guard either.
        if !may_read(&asker.0, record) {
            let why = "This artifact is from an agent on the other side of the line: what the \
                       owner's own agents make, and what the agents of an organization make, is \
                       shared by the owner or by an agent on the same side.";
            return Err(OrgRefusal::new(403, OTHER_ORG, why));
        }
        Ok(())
    }
}

/// What others in an organization made is gone from this computer with the membership.
pub(super) fn forget(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder.join(media::FOLDER));
}
