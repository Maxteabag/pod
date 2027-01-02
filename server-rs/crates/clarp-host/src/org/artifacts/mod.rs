//! Artifacts of this computer that an organization has too.
//!
//! The organization's record of an artifact is the one that counts. What is shown here is one of
//! its revisions, with the owner's own words where the others have a mark, and at most one change
//! that is not there yet. How the two stand is written on the artifact ([`clarp_org::OrgLink`]).
//! What brings them together again is [`settle`], and it is arithmetic: nothing that somebody
//! there wrote is given to an agent here, and none is asked what to make of it.

mod access;
mod along;
mod begin;
mod by_hand;
mod cards;
mod changed;
mod compared;
mod holders;
mod in_message;
mod incoming;
mod meant;
mod media;
mod names;
mod news;
mod outgoing;
mod pull;
mod put_back;
mod refused;
mod removal;
mod routes;
mod serve;
mod settle;
mod sharing;
mod signed;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
mod theirs;
mod thrown_away;
mod unshare;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use clarp_kernel::artifacts::{Artifact, ArtifactBook};
use clarp_org::{LinkState, OrgLink};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub(super) use access::{Place, Reads, Rooms, Shelf};
pub(super) use along::{come_along, let_go, links_of, sends};
pub(super) use by_hand::hands_on;
pub(crate) use by_hand::{change, restore, share};
pub(super) use cards::{called, called_there, ended, shares};
pub(super) use changed::{Changed, in_words, is_among, meant, open_to, outside, since, under};
pub(super) use in_message::in_message;
pub(super) use outgoing::words_there;
pub(super) use refused::keeps_what_waits;
pub(super) use removal::removed;
pub(super) use routes::{published, routes};
pub(crate) use serve::SAID_TO_BE;
use settle::{Asking, Work};
pub(super) use signed::told_as;
use theirs::Theirs;
pub(crate) use thrown_away::{goes_there_too, goes_with, throws_away};

use super::Orgs;
use super::listener::News;
use super::members::Membership;
use super::routes::beside;
use super::server::OrgRefusal;
use super::who::Asker;
use crate::bound_privacy::{OTHER_ORG, Reader, may_read};
use crate::client_control::{controlled, nameless};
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
    /// Those being looked at by themselves now.
    busy: Mutex<HashMap<String, Busy>>,
    /// What was heard of one there and not looked at yet: the revision it has.
    heard: Mutex<HashMap<String, u64>>,
    /// Where an agent's thread says which of its shared artifacts changed.
    news: OnceLock<UnboundedSender<String>>,
    /// One change of what is known of the organizations' files at a time.
    files: Arc<Mutex<()>>,
    /// One look at who has something shared at a time: whoever needs to know that waits for it.
    looking: tokio::sync::Mutex<()>,
}

/// One that is being looked at.
#[derive(Default)]
struct Busy {
    /// There is more to do since.
    more: bool,
    /// Ends the wait for the next try: that there is more to do may be that its server can be
    /// reached again.
    at_once: Arc<Notify>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    /// Is held while what was fetched of an organization is changed.
    pub(super) fn fetched(&self) -> Arc<Mutex<()>> {
        self.files.clone()
    }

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

    /// Whoever asks has to look at this one from here on, and is told what ends a wait. `None`:
    /// somebody does already, and goes on once more.
    fn begins(&self, artifact_id: &str) -> Option<Arc<Notify>> {
        let mut busy = held(&self.busy);
        if let Some(busy) = busy.get_mut(artifact_id) {
            busy.more = true;
            busy.at_once.notify_one();
            return None;
        }
        let begun = busy.entry(artifact_id.to_string()).or_default();
        Some(begun.at_once.clone())
    }

    /// Whether it has to be looked at once more; it is over where it has not.
    fn goes_on(&self, artifact_id: &str, must: bool) -> bool {
        let mut busy = held(&self.busy);
        let more = busy
            .get_mut(artifact_id)
            .is_some_and(|busy| std::mem::take(&mut busy.more));
        if !must && !more {
            busy.remove(artifact_id);
        }
        must || more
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
    for org in app.org.all() {
        if let Ok(files) = media::Files::of(&app.org, &org.org_id()) {
            files.sweep();
        }
    }
    look(app, |_| true);
    let late = app.clone();
    tokio::spawn(async move {
        holders::open(&late).await;
        look(&late, |_| true);
    });
    let app = app.clone();
    tokio::spawn(async move {
        while let Some(artifact_id) = told.recv().await {
            if let Some(at_once) = app.org.desk().begins(&artifact_id) {
                let app = app.clone();
                tokio::spawn(async move { keep_up(&app, &artifact_id, &at_once).await });
            }
        }
    });
}

/// Every artifact of this computer that is shared, with where: also what came by a link, which is in
/// no agent's chat.
pub(super) fn links(app: &App) -> Vec<(String, OrgLink)> {
    let directory = app.fleet.directory();
    let of = |member: &Arc<Member>| links_in(&member.agent.view().books.artifacts);
    directory.makers().flat_map(of).collect()
}

/// Those of one agent. One that was thrown away is none.
fn links_in(made: &ArtifactBook) -> Vec<(String, OrgLink)> {
    made.artifacts()
        .filter(|artifact| artifact.deleted_at.is_none())
        .filter_map(|artifact| Some((artifact.artifact_id.clone(), link_of(artifact)?)))
        .collect()
}

/// Looks at every artifact shared with an organization `which` names, and at what waits to go
/// into one of somebody else's there.
pub(super) fn look(app: &App, which: impl Fn(&str) -> bool) {
    let desk = app.org.desk();
    for (artifact_id, link) in links(app) {
        if which(&link.org_id) {
            desk.hears(&artifact_id, ANY);
        }
    }
    for org_id in app
        .org
        .all()
        .iter()
        .map(|org| org.org_id())
        .filter(|org_id| which(org_id))
    {
        for artifact_id in theirs::waiting(&app.org, &org_id) {
            desk.hears(&artifact_id, ANY);
        }
    }
}

/// Everything this member finds there was `listed`. What this computer has of it follows, where it
/// is another than it was. Without a list each of them is looked at by itself.
pub(super) async fn caught_up(
    app: &App,
    org: &Arc<Membership>,
    listed: Option<&serde_json::Value>,
) -> Result<(), OrgRefusal> {
    if let Some(listed) = listed {
        org.shelf.takes(listed);
    }
    let mut there = listed.map(revisions).unwrap_or_default();
    let (org_id, desk) = (org.org_id(), app.org.desk());
    let mut own = BTreeSet::new();
    for (artifact_id, link) in links(app)
        .into_iter()
        .filter(|(_, link)| link.org_id == org_id)
    {
        let known = there.get(&link.org_artifact_id) == Some(&link.revision);
        if link.waits() || !known {
            desk.hears(&artifact_id, ANY);
        }
        own.insert(link.org_artifact_id);
    }
    let (theirs, files) = (
        Theirs::of(&app.org, &org_id)?,
        media::Files::of(&app.org, &org_id)?,
    );
    let kept = theirs.ids().into_iter().chain(files.artifacts());
    let kept: BTreeMap<String, theirs::Known> = kept
        .filter(|id| !own.contains(id))
        .map(|id| (id.clone(), theirs.get(&id)))
        .collect();
    let rooms = kept.values().filter_map(|known| known.room.as_deref());
    for room in rooms.filter(|_| listed.is_some()).collect::<BTreeSet<_>>() {
        // Where the list of a chat cannot be read, each of its is looked at too.
        if let Ok(of_it) = access::in_room(org, room).await {
            there.extend(revisions(&of_it));
        }
    }
    for (id, known) in &kept {
        // What is on no list may be closed to this member by now.
        let missing = !there.contains_key(id) && !known.gone;
        if missing || known.is_waiting() {
            desk.hears(&theirs::local_id(&org_id, id), ANY);
        }
    }
    Ok(())
}

/// Which revision each artifact of a list has.
fn revisions(listed: &serde_json::Value) -> HashMap<String, u64> {
    let rows = listed["artifacts"].as_array().into_iter().flatten();
    let of =
        |row: &serde_json::Value| Some((row["id"].as_str()?.to_owned(), row["revision"].as_u64()?));
    rows.filter_map(of).collect()
}

/// The organization's server told something of an artifact.
pub(super) async fn heard(app: &App, org: &Arc<Membership>, news: &News) {
    let (id, revision) = match news {
        News::Artifact { id, revision, .. } => (id, *revision),
        News::Access { id } | News::Gone { id } => (id, ANY),
        News::Message { .. } | News::Transcript { .. } | News::Recording { .. } => return,
    };
    let org_id = org.org_id();
    let desk = app.org.desk();
    let of_it =
        |(_, link): &(String, OrgLink)| link.org_id == org_id && link.org_artifact_id == *id;
    if let Some((artifact_id, _)) = links(app).into_iter().find(of_it) {
        return desk.hears(&artifact_id, revision);
    }
    if matches!(news, News::Gone { .. }) {
        let (orgs, org, id) = (app.org.clone(), org.clone(), id.clone());
        let gone = beside(move || closed(&orgs, &org, &id)).await;
        if let Err(why) = gone {
            eprintln!("clarp-host: what was fetched of an artifact is still here: {why}");
        }
    }
    let waits = Theirs::of(&app.org, &org_id).is_ok_and(|theirs| theirs.get(id).waits.is_some());
    if waits || matches!(news, News::Access { .. }) {
        desk.hears(&theirs::local_id(&org_id, id), revision);
    }
}

/// This member can read one of somebody else's no more: nothing that was fetched of it stays.
fn closed(orgs: &Orgs, org: &Membership, id: &str) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    media::Files::of(orgs, &org_id)?.forget(id)?;
    // Its place is the last thing that is forgotten. Whoever asks for one whose place is not known
    // is told by this mark that it was closed to them, and not that there never was one.
    Theirs::of(orgs, &org_id)?.is_gone(id, true)?;
    org.shelf.forget(id);
    Ok(())
}

async fn keep_up(app: &App, artifact_id: &str, at_once: &Notify) {
    let desk = app.org.desk();
    let mut wait = AGAIN_FIRST;
    let mut again = false;
    loop {
        let heard = desk.takes_heard(artifact_id);
        let done = by_itself(app, artifact_id, heard, again).await;
        again = done.is_err_and(|why| why.passing());
        if again {
            if let Some(heard) = heard {
                desk.heard_again(artifact_id, heard);
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => wait = (wait * 2).min(AGAIN_MOST),
                () = at_once.notified() => {}
            }
        }
        if !desk.goes_on(artifact_id, again) {
            return;
        }
    }
}

/// Brings an artifact and the organization's record of it together, where there is a reason to:
/// something waits here, or something was heard from there. The server is asked for no other.
/// `again`: a moment ago it did not get through.
async fn by_itself(
    app: &App,
    artifact_id: &str,
    heard: Option<u64>,
    again: bool,
) -> Result<(), OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let Some(shared) = Shared::find(app, artifact_id) else {
        return theirs::by_itself(app, artifact_id, heard, one).await;
    };
    // What was refused when it was to be shared is not asked for again before somebody wants that.
    let Some(link) = shared.link().filter(|link| !link.is_refused()) else {
        return Ok(());
    };
    // Where the two did not go together, what was written here since may go together with theirs.
    let waits = link.waits() || matches!(link.state, LinkState::Conflict(..));
    if !waits && heard.is_none_or(|heard| heard != ANY && heard <= link.revision) {
        return Ok(());
    }
    let work = shared.work(app);
    let left = link.is_closed() && again;
    let settled = work.on_its_own(one, move |work| {
        let settled = work.settle(Asking::Itself);
        settled.inspect_err(|why| match left {
            true => work.tells_of_the_rest(why),
            false => work.tells(why, false),
        })
    });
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

    /// What its owner sees it called. Somebody else may have given it another name there.
    fn title(&self) -> String {
        self.artifact.as_shown().title.clone()
    }

    fn work(&self, app: &App) -> Work {
        Work {
            app: app.clone(),
            runtime: tokio::runtime::Handle::current(),
            holder: self.member.clone(),
            artifact_id: self.artifact.artifact_id.clone(),
            made: RefCell::default(),
            missing: Cell::default(),
        }
    }

    /// Whether this one may have it sent there. What an agent with a provider of its own says is
    /// kept to that provider: only the owner in person has it leave. An agent that has an app do it
    /// may have sent what it may by itself.
    fn may(&self, app: &App, asker: &Asker, org_id: &str) -> Result<(), OrgRefusal> {
        let record = &self.member.record;
        if let Some(refused) = crosses(record, org_id) {
            return Err(refused);
        }
        if record.bound() && (asker.0 != Reader::Owner || controlled()) {
            let why = format!(
                "{} works with a model provider of its own: only the owner in person shares what \
                 it made.",
                record.persona
            );
            return Err(OrgRefusal::new(403, "owner_only", why));
        }
        // Whoever may not read it does not have it sent. The guard at the routes refuses that
        // before it comes this far; nothing leaves by a way that leads past the guard either.
        let by = match nameless() {
            Some(_) => asker.0.clone(),
            None => asker.who_acts(app).0,
        };
        if !may_read(&by, record) {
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
    forget_fetched(folder);
    let _ = std::fs::remove_dir_all(folder.join(theirs::FOLDER));
}

/// The files that were fetched of what others there made are gone. What waits to go there stays.
pub(super) fn forget_fetched(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder.join(media::FOLDER));
}
