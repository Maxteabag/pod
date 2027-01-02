//! What the agents of this computer follow in an organization.
//!
//! An agent is not told of it in its own conversation. What is heard of an organization
//! ([`super::listener`]) is written down with whoever may follow it, as an id and a revision
//! ([`Following`]), and looked at one after the other ([`turn`]): whether it is among what is
//! followed, whether the agent may read it, and who made it. What it says is read by a turn that
//! has nothing to act with, and whether it matters is for the model of that turn. What that turn
//! wrote for them is shown to the owner ([`note`]).
//!
//! There is no way from here into an agent's own conversation: nothing in this folder says
//! anything to an agent.

mod changes;
mod limit;
mod note;
mod routes;
mod shown;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
mod turn;
mod words;
mod writers;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clarp_org::follow::{Following, Hears, To};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{MutexGuard, Notify};
use tokio::task::AbortHandle;

pub(crate) use changes::WAIT_MOST;
pub(super) use limit::Limit;
pub(super) use routes::routes;
pub(super) use shown::Shown;
use turn::Look;
pub(super) use words::{Call, Change, Step, followed};

use super::artifacts;
use super::audit::{self, Entry};
use super::listener::News;
use super::members::{Membership, held};
use super::rooms::{AGAIN_LATEST, AGAIN_SOONEST, Pace, Seat, approval};
use super::server::OrgRefusal;
use crate::agent::Unavailable;
use crate::edge::App;

/// The kind they are kept under, one record for each.
pub(super) const KIND: &str = "org-subscriptions";

/// What is kept of them, declared once (`kept.rs`).
pub(crate) const KEPT: &[crate::kept::Kind] = &[
    crate::kept::Kind::book(
        KIND,
        crate::kept::Key::Plain,
        crate::kept::fits::<Subscription>,
    )
    .when_read(),
    limit::KEPT,
];

/// Something an agent follows, with what it remembers of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Subscription {
    pub id: String,
    pub org_id: String,
    pub agent_id: String,
    pub to: To,
    /// What whoever has it follow this wants it to look out for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    pub since_ms: i64,
    #[serde(default)]
    pub memory: Following,
}

impl Subscription {
    fn new(org_id: &str, agent_id: &str, to: To, since_ms: i64) -> Self {
        // An agent follows the same thing once, however often it is told to.
        let (what, which) = to.named();
        let named = [org_id, agent_id, what, which].join("\n");
        let id = format!("sub_{}", &clarp_org::sha256_hex(named.as_bytes())[..24]);
        Self {
            id,
            org_id: org_id.to_owned(),
            agent_id: agent_id.to_owned(),
            to,
            brief: String::new(),
            since_ms,
            memory: Following::default(),
        }
    }

    pub(super) fn is_of(&self, seat: &Seat) -> bool {
        self.org_id == seat.org_id
            && self.agent_id == seat.agent_id
            && matches!(&self.to, To::Room(room_id) if *room_id == seat.room_id)
    }

    /// Something happened in its organization. `None`: that is none of what it follows. Which
    /// scope an artifact is under is not told with it, so that is seen when it is looked at.
    fn hears(&mut self, news: &News) -> Option<Hears> {
        match (news, &self.to) {
            (News::Artifact { id, .. }, To::Artifact(followed)) if id != followed => None,
            (News::Artifact { id, revision, .. }, _) => Some(self.memory.hears(id, *revision)),
            (
                News::Transcript {
                    room_id, call_id, ..
                },
                To::Room(followed),
            ) if room_id == followed => Some(self.memory.hears_call(call_id)),
            _ => None,
        }
    }

    /// The room it speaks in.
    fn room_id(&self) -> &str {
        match &self.to {
            To::Room(room_id) => room_id,
            _ => "",
        }
    }
}

// ---- as they are kept ----------------------------------------------------------------------------

/// Everything the agents of this computer follow.
pub(super) async fn all(app: &App) -> Result<Vec<Subscription>, Unavailable> {
    let kept = app.fleet.kept_listed(KIND).await?;
    let read = |(_, bytes): (String, Vec<u8>)| serde_json::from_slice(&bytes).ok();
    Ok(kept.into_iter().filter_map(read).collect())
}

/// One of them as it stands now.
async fn one(app: &App, id: &str) -> Result<Option<Subscription>, Unavailable> {
    let kept = app.fleet.kept_book(KIND, id.to_owned()).await?;
    Ok(kept.and_then(|kept| serde_json::from_slice(&kept).ok()))
}

async fn keep(app: &App, of: &Subscription) -> Result<(), Unavailable> {
    let bytes = serde_json::to_vec(of).map_err(|why| Unavailable::new(why.to_string()))?;
    app.fleet.keep(KIND, of.id.clone(), Some(bytes)).await
}

/// Changes one as it stands now. `None`: it is not followed any more.
async fn change<T>(
    app: &App,
    id: &str,
    change: impl FnOnce(&mut Subscription) -> T,
) -> Result<Option<T>, Unavailable> {
    let _one = app.org.follows().changing.lock().await;
    let Some(mut of) = one(app, id).await? else {
        return Ok(None);
    };
    let before = of.clone();
    let said = change(&mut of);
    if of != before {
        keep(app, &of).await?;
    }
    Ok(Some(said))
}

/// Has an agent follow something from here on. `there` is what there is of it now, with the
/// revisions: it is woken for what comes after. One that is followed already keeps what is
/// remembered of it.
async fn begin(
    app: &App,
    new: Subscription,
    there: &[(String, u64)],
    brief: Option<String>,
) -> Result<Subscription, Unavailable> {
    let _one = app.org.follows().changing.lock().await;
    let mut of = match one(app, &new.id).await? {
        Some(known) => known,
        None => {
            let mut of = new;
            for (id, revision) in there {
                of.memory.saw(id, *revision);
            }
            of
        }
    };
    if let Some(brief) = brief {
        of.brief = brief;
    }
    keep(app, &of).await?;
    Ok(of)
}

/// Ends those that `gone` names, with what was being looked at for them and what that still wanted
/// of the owner.
async fn end(
    app: &App,
    gone: impl Fn(&Subscription) -> bool,
) -> Result<Vec<Subscription>, Unavailable> {
    let follows = app.org.follows();
    let gone: Vec<Subscription> = {
        let _one = follows.changing.lock().await;
        let mut all = all(app).await?;
        all.retain(gone);
        let keys = all.iter().map(|of| (KIND, of.id.clone())).collect();
        app.fleet.change_together(Vec::new(), keys).await?;
        all
    };
    for of in &gone {
        follows.halt(&of.id);
    }
    ask_no_more(app, &gone).await;
    Ok(gone)
}

/// This computer left the organization: nobody follows anything there any more.
pub(super) async fn left(app: &App, org_id: &str) -> Result<(), OrgRefusal> {
    end(app, |of| of.org_id == org_id).await?;
    limit::forget(app, |limit| limit.org_id == org_id).await?;
    Ok(())
}

/// An agent works for `now` from here on: it follows nothing in any other organization.
pub(super) async fn moved(app: &App, agent_id: &str, now: Option<&str>) -> Result<(), Unavailable> {
    let elsewhere =
        |whose: &str, org_id: &str| whose == agent_id && !app.org.works_for(now, org_id);
    end(app, |of| elsewhere(&of.agent_id, &of.org_id)).await?;
    limit::forget(app, |limit| elsewhere(&limit.agent_id, &limit.org_id)).await
}

/// These seats are taken no more, and with each goes what its agent followed of the room.
pub(super) async fn unseated(app: &App, seats: &[Seat]) -> Result<(), Unavailable> {
    if seats.is_empty() {
        return Ok(());
    }
    end(app, |of| seats.iter().any(|seat| of.is_of(seat)))
        .await
        .map(|_| ())
}

/// Nothing more is looked at for this agent, which nothing wakes here now. What it follows stays as
/// it is for as long as the lock on it is held.
pub(super) async fn at_rest<'a>(
    app: &'a App,
    agent_id: &str,
) -> Result<MutexGuard<'a, ()>, Unavailable> {
    let follows = app.org.follows();
    for of in all(app).await?.iter().filter(|of| of.agent_id == agent_id) {
        follows.halt(&of.id);
    }
    Ok(follows.changing.lock().await)
}

/// These are followed here no more: what they still wanted of the owner is asked no longer.
pub(super) async fn ask_no_more(app: &App, those: &[Subscription]) {
    for of in those {
        let from = json!({ "subscription_id": of.id });
        approval::take_back(app, &of.agent_id, approval::CHANGE, from).await;
    }
}

/// What owners set for all that their agents here follow.
pub(super) async fn limits(app: &App) -> Result<Vec<Limit>, Unavailable> {
    limit::all(app).await
}

/// Those of these limits whose agent has none of its own here yet. Nobody sets one for as long as
/// the lock is held.
pub(super) async fn not_set_yet<'a>(
    app: &'a App,
    limits: &[Limit],
) -> Result<(Vec<Limit>, MutexGuard<'a, ()>), Unavailable> {
    let one = app.org.follows().changing.lock().await;
    let here = limit::all(app).await?;
    let is_new = |limit: &&Limit| here.iter().all(|set| !set.is_for_the_same_as(limit));
    Ok((limits.iter().filter(is_new).cloned().collect(), one))
}

/// What the agent of this seat follows of its room, where it does.
pub(super) async fn of_seat(app: &App, seat: &Seat) -> Result<Option<Subscription>, Unavailable> {
    let to = To::Room(seat.room_id.clone());
    one(
        app,
        &Subscription::new(&seat.org_id, &seat.agent_id, to, 0).id,
    )
    .await
}

/// The agent of this seat was halted: it looks at nothing there until it goes on.
pub(super) fn halted(app: &App, seat: &Seat) {
    let to = To::Room(seat.room_id.clone());
    app.org
        .follows()
        .halt(&Subscription::new(&seat.org_id, &seat.agent_id, to, 0).id);
}

/// The agent of this seat goes on. What came meanwhile is looked at now.
pub(super) async fn goes_on(app: &App, seat: &Seat) -> Result<(), Unavailable> {
    if let Some(of) = of_seat(app, seat)
        .await?
        .filter(|of| of.memory.waiting() > 0)
    {
        wake(app, &of.id);
    }
    Ok(())
}

/// This agent can be woken here again. What came meanwhile of what it follows is looked at now.
pub(super) async fn is_back(app: &App, agent_id: &str) -> Result<(), Unavailable> {
    let waits = |of: &Subscription| of.agent_id == agent_id && of.memory.waiting() > 0;
    for of in all(app).await?.into_iter().filter(waits) {
        wake(app, &of.id);
    }
    Ok(())
}

/// A person wrote in the room of this seat.
pub(super) async fn a_person_wrote(app: &App, seat: &Seat) -> Result<(), Unavailable> {
    let to = To::Room(seat.room_id.clone());
    let id = Subscription::new(&seat.org_id, &seat.agent_id, to, 0).id;
    change(app, &id, |of| of.memory.a_person_acted())
        .await
        .map(|_| ())
}

// ---- what is heard -------------------------------------------------------------------------------

/// Something happened in an organization. Whoever may follow it has it looked at.
pub(super) async fn heard(app: &App, org: &Membership, news: &News) -> Result<(), Unavailable> {
    let org_id = org.org_id();
    for of in all(app).await?.into_iter().filter(|of| of.org_id == org_id) {
        // Most of what happens is none of what one follows, and is not worth a change.
        if of.clone().hears(news).is_none() {
            continue;
        }
        match change(app, &of.id, |of| of.hears(news)).await?.flatten() {
            Some(Hears::News) => wake(app, &of.id),
            Some(Hears::TooMany) => {
                let why = "more waits to be looked at than is kept: what is new there is not \
                           looked at";
                too_many(app, &of, why).await;
            }
            Some(Hears::Known) | None => {}
        }
    }
    Ok(())
}

async fn too_many(app: &App, of: &Subscription, why: &str) {
    let entry = Entry::by_hand("too_many", of.room_id(), why).agent(&of.agent_id);
    audit::note(app, &of.org_id, entry).await;
}

/// The organization is listened to again, and `listed` is everything outside of its chats. Without
/// a list, only what waited until it could be reached is looked at.
pub(super) async fn caught_up(
    app: &App,
    org: &Arc<Membership>,
    listed: Option<&Value>,
) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    let mut caught = Ok(());
    for of in all(app).await?.into_iter().filter(|of| of.org_id == org_id) {
        // That one of them has to wait keeps none of the others.
        if let Err(why) = catches_up(app, org, &of, listed).await {
            caught = Err(why);
        }
    }
    caught
}

/// Has whatever has another revision than it was looked at with looked at, also where the server
/// does not tell any more what happened meanwhile, and so what waited until it could be reached.
async fn catches_up(
    app: &App,
    org: &Arc<Membership>,
    of: &Subscription,
    listed: Option<&Value>,
) -> Result<(), OrgRefusal> {
    let there = match listed {
        Some(listed) => artifacts::under(app, org, &of.agent_id, &of.to, listed).await,
        None => Ok(Vec::new()),
    };
    let (there, caught) = match there {
        Err(why) if why.passing() => (Vec::new(), Err(why)),
        // It sits there no more, or the room is gone: that is seen where it is looked at.
        there => (there.unwrap_or_default(), Ok(())),
    };
    let behind = |of: &mut Subscription| {
        for (id, revision) in &there {
            if of.memory.is_behind(id, *revision) {
                of.memory.hears(id, *revision);
            }
        }
        of.memory.waiting() > 0
    };
    if change(app, &of.id, behind).await? == Some(true) {
        wake(app, &of.id);
    }
    caught
}

// ---- what runs -----------------------------------------------------------------------------------

/// What is looked at now.
#[derive(Default)]
pub(crate) struct Follows {
    /// One change of a subscription at a time.
    changing: tokio::sync::Mutex<()>,
    looks: Mutex<Looks>,
}

#[derive(Default)]
struct Looks {
    /// Those that have something looked at, by their ids.
    now: HashMap<String, Run>,
    /// When each agent had its last turns, by its id, for a limit of its owner's: it holds for all
    /// that the agent follows.
    paces: HashMap<String, Pace>,
    begun: u64,
}

struct Run {
    /// Which run this is: one that was halted ends nothing of the next.
    run: u64,
    /// Something more was heard since.
    more: bool,
    /// Ends the wait for a server that did not answer.
    at_once: Arc<Notify>,
    task: Option<AbortHandle>,
}

impl Follows {
    /// Ends what is being looked at for this one.
    fn halt(&self, id: &str) {
        let look = held(&self.looks).now.remove(id);
        if let Some(task) = look.and_then(|look| look.task) {
            task.abort();
        }
    }

    /// Whether something is being looked at for it.
    fn busy(&self, id: &str) -> bool {
        held(&self.looks).now.contains_key(id)
    }

    /// Whether there is more to look at since; it is over where there is not.
    fn goes_on(&self, id: &str, run: u64) -> bool {
        let mut looks = held(&self.looks);
        let Some(look) = looks.now.get_mut(id).filter(|look| look.run == run) else {
            return false;
        };
        let more = std::mem::take(&mut look.more);
        if !more {
            looks.now.remove(id);
        }
        more
    }

    /// How long it is until this agent has a turn again, where it has `most` of them in an hour.
    /// `None`: it has one now.
    fn waits(&self, agent_id: &str, most: Option<usize>) -> Option<Duration> {
        let mut looks = held(&self.looks);
        looks.paces.get_mut(agent_id)?.waits(Instant::now(), most?)
    }

    /// Takes a turn for this agent. `false`: of the `most` it has in an hour there is none left.
    fn takes_a_turn(&self, agent_id: &str, most: Option<usize>) -> bool {
        let (mut looks, now) = (held(&self.looks), Instant::now());
        let pace = looks.paces.entry(agent_id.to_owned()).or_default();
        match most {
            Some(most) => pace.takes(now, most),
            None => {
                pace.had_one(now);
                true
            }
        }
    }
}

/// Has what waits for this one looked at, after what is looked at now.
fn wake(app: &App, id: &str) {
    let mut looks = held(&app.org.follows().looks);
    if let Some(look) = looks.now.get_mut(id) {
        look.more = true;
        look.at_once.notify_one();
        return;
    }
    looks.begun += 1;
    let (run, at_once) = (looks.begun, Arc::new(Notify::new()));
    let (of, name, again) = (app.clone(), id.to_owned(), at_once.clone());
    let task = tokio::spawn(async move {
        loop {
            look_on(&of, &name, &again).await;
            if !of.org.follows().goes_on(&name, run) {
                return;
            }
        }
    });
    let look = Run {
        run,
        more: false,
        at_once,
        task: Some(task.abort_handle()),
    };
    looks.now.insert(id.to_owned(), look);
}

/// Looks at one thing after the other until nothing waits. While the organization's server does not
/// answer it is tried again.
async fn look_on(app: &App, id: &str, at_once: &Notify) {
    let mut waits = AGAIN_SOONEST;
    // What could not be read just now is left for when everything else was looked at.
    let mut later = BTreeSet::new();
    loop {
        match turn::next(app, id, &mut later, at_once).await {
            Ok(Look::Done) => {
                waits = AGAIN_SOONEST;
                continue;
            }
            Ok(Look::Later) => continue,
            Ok(Look::Nothing) if later.is_empty() => return,
            Ok(Look::Nothing) => later.clear(),
            Err(why) if why.passing() => {}
            // It waits still, and is looked at when the organization can be reached again.
            Err(why) => {
                eprintln!("clarp-host: a change in an organization is not looked at: {why}");
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(waits) => waits = (waits * 2).min(AGAIN_LATEST),
            () = at_once.notified() => {}
        }
    }
}
