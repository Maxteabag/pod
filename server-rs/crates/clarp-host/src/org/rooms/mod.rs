//! The agents of this computer that sit in an organization's rooms.
//!
//! A room is followed over its server's stream for as long as an agent sits in it ([`stream`]).
//! Each message is checked against the organization's signature before anything reads it, and
//! what an agent does about it is the room's memory's to say ([`clarp_org::RoomMemory`]). An
//! answer is made in a turn that has nothing to act with ([`turn`]): the agent's own
//! conversation, its tools and its folder are no part of it. What somebody in the room wants
//! beyond that is put to the owner in private ([`approval`]).

mod acts;
pub(crate) mod approval;
mod files;
mod mind;
pub(crate) mod rehearsal;
mod routes;
mod stream;
mod turn;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use clarp_org::{DEFAULT_MAX_HOPS, RoomMemory, Verified, Wake};
use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;

pub(crate) use routes::{may_sit, routes, seated};

use super::server::OrgRefusal;
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};

/// The kind the seats are kept under, one record for each.
const SEATS: &str = "org-room-seats";

/// What the rooms keep, declared once (`kept.rs`).
pub(crate) const KEPT: &[crate::kept::Kind] =
    &[
        crate::kept::Kind::book(SEATS, crate::kept::Key::Plain, crate::kept::fits::<Seat>)
            .when_read(),
    ];

/// An agent's place in a room, with what it remembers of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seat {
    pub org_id: String,
    pub room_id: String,
    #[serde(default)]
    pub room_name: String,
    /// The group whose room it is, when it is one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_slug: Option<String>,
    #[serde(default = "most_hops")]
    pub max_hops: u64,
    pub agent_id: String,
    #[serde(default)]
    pub wake: Wake,
    /// What it is mentioned by beside its own names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handles: Vec<String>,
    /// What whoever seated it wants it to know and to do there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    pub seated_at_ms: i64,
    #[serde(default)]
    pub memory: RoomMemory,
}

fn most_hops() -> u64 {
    DEFAULT_MAX_HOPS
}

impl Seat {
    pub(crate) fn key(&self) -> String {
        seat_key(&self.org_id, &self.room_id, &self.agent_id)
    }

    /// What the agent is mentioned by: its name, its name as one word, its session, and what it
    /// was given for this room.
    fn mentioned_by(&self, agent: &AgentRecord) -> Vec<String> {
        let mut names = vec![
            agent.persona.clone(),
            agent
                .persona
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("-"),
            agent.session.clone(),
        ];
        names.extend(self.handles.iter().cloned());
        names
    }
}

fn seat_key(org_id: &str, room_id: &str, agent_id: &str) -> String {
    format!("{org_id}/{room_id}/{agent_id}")
}

/// Whether a room's id is fit to name a folder and to stand in an address.
pub(super) fn valid_room_id(id: &str) -> bool {
    clarp_org::artifact_id(id).as_deref() == Some(id)
}

fn no_such_room() -> OrgRefusal {
    OrgRefusal::new(404, "room_not_found", "There is no such room.")
}

impl From<Unavailable> for OrgRefusal {
    fn from(why: Unavailable) -> Self {
        OrgRefusal::new(503, "not_kept", why.0)
    }
}

// ---- the seats, as they are kept -------------------------------------------------------------

/// Every seat on this computer.
pub(crate) async fn seats(app: &App) -> Result<Vec<Seat>, Unavailable> {
    let kept = app.fleet.kept_listed(SEATS).await?;
    Ok(kept
        .into_iter()
        .filter_map(|(_, bytes)| serde_json::from_slice(&bytes).ok())
        .collect())
}

/// The seats in one room.
pub(super) async fn seats_in(
    app: &App,
    org_id: &str,
    room_id: &str,
) -> Result<Vec<Seat>, Unavailable> {
    let mut seats = seats(app).await?;
    seats.retain(|seat| seat.org_id == org_id && seat.room_id == room_id);
    Ok(seats)
}

/// A seat as it stands now, by its key.
async fn held_seat(app: &App, key: &str) -> Result<Option<Seat>, Unavailable> {
    let kept = app.fleet.kept_book(SEATS, key.to_string()).await?;
    Ok(kept.and_then(|kept| serde_json::from_slice(&kept).ok()))
}

/// The agent of a seat, where it can hear the room: it was not put away, and works for the
/// organization still.
fn present(app: &App, seat: &Seat) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    let agent = directory.member_by_id(&seat.agent_id)?;
    let record = &agent.record;
    let here = record.archived_at_ms.is_none() && record.deleted_at_ms.is_none();
    let works = app.org.works_for(record.org_id.as_deref(), &seat.org_id);
    (here && works).then(|| agent.clone())
}

/// Changes a seat as it stands now. `None`: nobody sits there any more.
pub(super) async fn change<T>(
    app: &App,
    key: &str,
    change: impl FnOnce(&mut Seat) -> T,
) -> Result<Option<T>, Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let Some(mut seat) = held_seat(app, key).await? else {
        return Ok(None);
    };
    let before = seat.clone();
    let said = change(&mut seat);
    if seat != before {
        keep(app, &seat).await?;
    }
    Ok(Some(said))
}

async fn keep(app: &App, seat: &Seat) -> Result<(), Unavailable> {
    let bytes = serde_json::to_vec(seat).map_err(|why| Unavailable::new(why.to_string()))?;
    app.fleet.keep(SEATS, seat.key(), Some(bytes)).await
}

/// Has an agent sit in a room, or sit there on other terms, and follows the room.
pub(super) async fn seat(app: &App, seat: Seat) -> Result<(), Unavailable> {
    {
        let _one = app.org.rooms().changing.lock().await;
        keep(app, &seat).await?;
    }
    stream::follow(app, &seat.org_id, &seat.room_id);
    Ok(())
}

/// Takes seats away, and ends what their agents were answering and what the room still wanted
/// of their owner.
async fn unseat(app: &App, gone: impl Fn(&Seat) -> bool) -> Result<Vec<Seat>, Unavailable> {
    let bridge = app.org.rooms();
    let gone: Vec<Seat> = {
        let _one = bridge.changing.lock().await;
        let gone: Vec<Seat> = seats(app)
            .await?
            .into_iter()
            .filter(|seat| gone(seat))
            .collect();
        let keys = gone.iter().map(|seat| (SEATS, seat.key())).collect();
        app.fleet.change_together(Vec::new(), keys).await?;
        gone
    };
    for seat in &gone {
        bridge.turns.halt(&seat.key());
        approval::take_back(app, seat).await;
    }
    Ok(gone)
}

/// This computer left the organization: nobody sits in its rooms any more.
pub(super) async fn left(app: &App, org_id: &str) -> Result<(), OrgRefusal> {
    unseat(app, |seat| seat.org_id == org_id).await?;
    super::audit::forget(app, org_id).await?;
    Ok(())
}

/// An agent works for `now` from here on: it sits in no other organization's rooms.
pub(super) async fn moved(app: &App, agent_id: &str, now: Option<&str>) -> Result<(), Unavailable> {
    let elsewhere =
        |seat: &Seat| seat.agent_id == agent_id && !app.org.works_for(now, &seat.org_id);
    unseat(app, elsewhere).await.map(|_| ())
}

/// Follows every room an agent of this computer sits in.
pub fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        match seats(&app).await {
            Ok(seats) => {
                for seat in seats {
                    stream::follow(&app, &seat.org_id, &seat.room_id);
                }
            }
            Err(why) => app.fleet.unread(SEATS, &why.0),
        }
    });
}

// ---- what runs ---------------------------------------------------------------------------------

/// The rooms that are followed now, and the answers under way.
#[derive(Default)]
pub(crate) struct Bridge {
    followed: Mutex<HashMap<(String, String), stream::Follower>>,
    pub(super) turns: Turns,
    /// One change of a seat at a time.
    changing: tokio::sync::Mutex<()>,
    /// One change of the shield's record at a time.
    pub(super) noting: tokio::sync::Mutex<()>,
    /// The model of every room turn, in a test.
    #[cfg(test)]
    pub(crate) scripted: Mutex<Option<mind::Script>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A message an agent is to answer, with the room as it was then.
#[derive(Debug, Clone)]
pub(super) struct ToAnswer {
    pub asked: Verified,
    pub before: Vec<Verified>,
    pub hop: u64,
}

/// The answers of each seat: one after the other, in the order they were asked for.
#[derive(Default)]
pub(super) struct Turns(Mutex<Answering>);

#[derive(Default)]
struct Answering {
    seats: HashMap<String, Waiting>,
    begun: u64,
}

struct Waiting {
    /// Which run of answers this is: one that was halted takes nothing from the next.
    run: u64,
    waits: VecDeque<ToAnswer>,
    task: Option<AbortHandle>,
}

impl Turns {
    /// Has the agent of this seat answer, after what it answers now.
    pub(super) fn add(&self, app: &App, key: &str, turn: ToAnswer) {
        let mut answering = held(&self.0);
        if let Some(waiting) = answering.seats.get_mut(key) {
            waiting.waits.push_back(turn);
            return;
        }
        answering.begun += 1;
        let run = answering.begun;
        let waiting = Waiting {
            run,
            waits: VecDeque::from([turn]),
            task: None,
        };
        answering.seats.insert(key.to_string(), waiting);
        let (app, seat) = (app.clone(), key.to_string());
        let task = tokio::spawn(async move {
            while let Some(turn) = app.org.rooms().turns.next(&seat, run) {
                turn::answer(&app, &seat, turn).await;
            }
        });
        if let Some(waiting) = answering.seats.get_mut(key) {
            waiting.task = Some(task.abort_handle());
        }
    }

    fn next(&self, key: &str, run: u64) -> Option<ToAnswer> {
        let mut answering = held(&self.0);
        let waiting = answering.seats.get_mut(key).filter(|w| w.run == run)?;
        let next = waiting.waits.pop_front();
        if next.is_none() {
            answering.seats.remove(key);
        }
        next
    }

    /// Ends what the agent of this seat is answering, and what it was to answer. A tool that is
    /// asked is ended with it.
    pub(super) fn halt(&self, key: &str) -> bool {
        let waiting = held(&self.0).seats.remove(key);
        if let Some(task) = waiting.and_then(|waiting| waiting.task) {
            task.abort();
            return true;
        }
        false
    }

    /// Whether an answer is under way.
    pub(super) fn busy(&self, key: &str) -> bool {
        held(&self.0).seats.contains_key(key)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
