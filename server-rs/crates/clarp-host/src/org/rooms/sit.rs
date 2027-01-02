//! Sitting down in a room, and asking to.
//!
//! Into a chat between two people an agent comes once its owner says so, in an app of theirs. What
//! was asked for here is written down until then, and the agent sits down on the terms it asked
//! for as soon as it was let in. One that was let in and that nobody here asked for sits there once
//! somebody here has it sit down: what an organization's server says alone wakes no agent.

use std::sync::Arc;

use clarp_org::{StoppedBy, Wake};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::MutexGuard;

use super::limit::{self, Limit};
use super::places::{self, Held, Left};
use super::two::{self, History, LetIn, NOT_LET_IN};
use super::{
    AGAIN_LATEST, AGAIN_SOONEST, Row, SEATS, Seat, ended, files, held_seat, history, mind, moves,
    no_such_room, row, seat_key, stream, works_there,
};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::kept::{Key, Kind, fits};
use crate::org::follow::{self, Subscription};
use crate::org::members::{Joined, Membership};
use crate::org::routes::{beside, text};
use crate::org::server::OrgRefusal;
use crate::org::{ask, listener};

/// The kind that requests are kept under, one record for each seat that is asked for.
pub(super) const ASKED: &str = "org-room-asked";
pub(super) const KEPT: Kind = Kind::book(ASKED, Key::Plain, fits::<Wish>).when_read();

/// What an agent sits in a room on. What is not named stays as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Terms {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wake: Option<Wake>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handles: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
}

impl Terms {
    pub(super) fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let given = |key: &str| asked.get(key).filter(|given| !given.is_null());
        let wake = given("wake").map(|wake| {
            serde_json::from_value(wake.clone()).map_err(|_| {
                let why =
                    "wake is \"mention\" (when it is mentioned) or \"every\" (every message).";
                OrgRefusal::new(400, "invalid_wake", why)
            })
        });
        let handles = given("handles").map(|handles| {
            serde_json::from_value(handles.clone()).map_err(|_| {
                let why = "handles is a list of names.";
                OrgRefusal::new(400, "invalid_handles", why)
            })
        });
        Ok(Self {
            wake: wake.transpose()?,
            handles: handles.transpose()?,
            brief: given("brief").map(|_| text(asked, "brief")),
        })
    }

    /// These, and what was asked for before where they do not name it.
    fn over(self, before: Self) -> Self {
        Self {
            wake: self.wake.or(before.wake),
            handles: self.handles.or(before.handles),
            brief: self.brief.or(before.brief),
        }
    }
}

/// Whether an agent can sit in a room of this organization: it works for it, and either
/// `room_full_access` is on for this organization or its tool can be asked with nothing to act
/// with.
pub(crate) fn may_sit(app: &App, record: &AgentRecord, org_id: &str) -> Result<(), OrgRefusal> {
    if !app.org.works_for(record.org_id.as_deref(), org_id) {
        let why = format!(
            "{} does not work for the organization {org_id}. Have it work there first: \
             pod-admin org bind --session {} --org {org_id}.",
            record.persona, record.session
        );
        return Err(OrgRefusal::new(409, "agent_not_in_org", why));
    }
    if app.org.room_full_access(app, org_id) {
        return Ok(());
    }
    mind::can_sit(record)
}

/// A room that an agent is about to sit down in.
struct Entered {
    room: Value,
    /// Its last messages, the oldest of them first: as many as a turn is shown.
    last: Vec<Value>,
    let_in: Option<LetIn>,
}

/// Nothing of a chat between two people is asked for before it is known that one of the two let
/// this agent in.
async fn entered(
    app: &App,
    org: &Arc<Membership>,
    room_id: &str,
    agent: &AgentRecord,
) -> Result<Entered, OrgRefusal> {
    let held = Held::read(app, (&org.org_id(), room_id)).await?;
    let (orgs, org) = (app.org.clone(), org.clone());
    let (room_id, agent) = (room_id.to_owned(), agent.clone());
    let entered = move || {
        let server = org.server();
        let room = stream::room(&server, &room_id)?;
        // A chat that no agent of this computer is in is not listed to it.
        let places = match room.as_ref().is_none_or(two::is_chat) {
            true => places::let_in((&orgs, &org), &room_id)?,
            false => None,
        };
        let let_in = match &places {
            Some(places) => {
                let its_own = places.of(&agent, &held).ok_or_else(two::not_let_in)?;
                Some(its_own.clone())
            }
            None => None,
        };
        let room = room.ok_or_else(no_such_room)?;
        let last = history::last(&server, &room_id, None, stream::SHOWN)?;
        Ok(Entered { room, last, let_in })
    };
    beside(entered).await
}

impl Entered {
    fn room_id(&self) -> &str {
        self.room["room_id"].as_str().unwrap_or_default()
    }

    /// The last message that an agent hears nothing of that sits down here now: the last one there
    /// is. One that `asked` to come in hears what was said since it did, as far as a turn is shown
    /// it: whoever let it in may have written to it at once, and this computer can hear of the yes
    /// much later. When that was its server says only of an agent that reads from there on
    /// ([`Seat::takes`]).
    fn heard_before(&self, asked: bool) -> u64 {
        let seq = |message: &Value| message["seq"].as_u64().unwrap_or(0);
        let asked_at = self.let_in.as_ref().and_then(|place| place.asked_at_ms);
        let first = asked_at.filter(|_| asked).and_then(|at| {
            let is_later = |message: &&Value| message["ts_ms"].as_i64() > Some(at);
            self.last.iter().find(is_later)
        });
        match first {
            Some(first) => seq(first).saturating_sub(1),
            None => self.last.last().map_or(0, seq),
        }
    }

    /// The seat an agent gets here, on these terms and on those it `asked` for. One who sits here
    /// already keeps what it remembers, and every term that is not named anew.
    fn seat(
        &self,
        joined: &Joined,
        agent: &AgentRecord,
        known: Option<Seat>,
        (terms, asked): (Terms, Option<&Wish>),
        now_ms: i64,
    ) -> Seat {
        let room = &self.room;
        let terms = match asked {
            Some(wish) => terms.over(wish.terms.clone()),
            None => terms,
        };
        let mut seat = known.unwrap_or_else(|| {
            let mut seat = Seat {
                org_id: joined.org_id.clone(),
                room_id: self.room_id().to_owned(),
                room_name: self.room_id().to_owned(),
                group_slug: None,
                dm: false,
                max_hops: super::most_hops(),
                agent_id: agent.agent_id.clone(),
                wake: Wake::default(),
                handles: Vec::new(),
                brief: String::new(),
                seated_at_ms: now_ms,
                let_in: None,
                memory: clarp_org::RoomMemory::default(),
            };
            seat.memory.after_seq = self.heard_before(asked.is_some());
            if room["stopped"] == true {
                let last = self.last.last().and_then(|last| last["ts_ms"].as_i64());
                seat.memory.stop(StoppedBy::Room, last.unwrap_or(0));
            }
            seat
        });
        seat.takes(room, joined, self.let_in.clone());
        seat.wake = terms.wake.unwrap_or(seat.wake);
        seat.handles = terms.handles.unwrap_or(seat.handles);
        seat.brief = terms.brief.unwrap_or(seat.brief);
        seat
    }
}

/// Has an agent sit down in a room that it may enter, on these terms and on those it asked for
/// before, or has it sit there on other terms. The room is followed from then on.
pub(super) async fn sit(
    app: &App,
    org: &Arc<Membership>,
    room_id: &str,
    agent: &AgentRecord,
    terms: Terms,
) -> Result<Seat, OrgRefusal> {
    // It may have a place there that is on its way from another computer, with what it remembers.
    moves::take_in(app, org, Some(room_id)).await?;
    let found = entered(app, org, room_id, agent).await?;
    let one = app.org.rooms().changing.lock().await;
    let asked = wish_for(app, &seat_key(&org.org_id(), room_id, &agent.agent_id)).await?;
    sits_down(app, org, &found, agent, (terms, asked), one).await
}

/// `one` is the lock on every seat and every request: between what is read here and what is
/// written nobody else sits down, or stops asking to.
async fn sits_down(
    app: &App,
    org: &Arc<Membership>,
    found: &Entered,
    agent: &AgentRecord,
    (terms, asked): (Terms, Option<Wish>),
    one: MutexGuard<'_, ()>,
) -> Result<Seat, OrgRefusal> {
    let joined = org.joined();
    let key = seat_key(&joined.org_id, found.room_id(), &agent.agent_id);
    // The place may have become another one's here since it was looked at.
    if let Some(place) = &found.let_in {
        let held = Held::read(app, (&joined.org_id, found.room_id())).await?;
        if !held.is_open_to(&agent.agent_id, &place.seat_id) {
            return Err(two::not_let_in());
        }
    }
    let sat = asked.as_ref().and_then(|wish| wish.sat.as_deref());
    let before = || sat.map(|sat| sat.seat.clone());
    let known = held_seat(app, &key).await?.or_else(before);
    let as_asked = (terms, asked.as_ref());
    let seat = found.seat(&joined, agent, known, as_asked, app.clock.now_ms());
    if let Some(folder) = files::folder(&app.org, &seat.org_id, &seat.room_id) {
        let made = beside(move || {
            files::make(&folder).map_err(|why| OrgRefusal::new(503, "not_kept", why.to_string()))
        });
        made.await?;
    }
    let mut rows = vec![row(SEATS, key.clone(), &seat)?];
    if let Some(sat) = sat {
        rows.extend(sat.rows(app).await?);
    }
    // Where it came in otherwise than it had asked to, nobody has to answer that any more.
    let its_own = seat.let_in.as_ref().map(|place| &place.seat_id);
    let other = asked.iter().filter(|wish| Some(&wish.seat_id) != its_own);
    for wish in other {
        rows.push(Left::asked(wish).row()?);
    }
    let mut no_longer = vec![ended::gone(&key)];
    no_longer.extend(asked.iter().map(Wish::gone));
    app.fleet.change_together(rows, no_longer).await?;
    drop(one);
    stream::follow(app, &seat.org_id, &seat.room_id);
    let Some(wish) = asked else {
        return Ok(seat);
    };
    match &wish.sat {
        None => ask::was_let_in(app, &wish, &seat, found.room["name"].as_str()).await,
        // It goes on there as it did before it was moved. What changed meanwhile is looked at.
        Some(sat) if sat.follows.is_some() => listener::lists_soon(app, org),
        Some(_) => {}
    }
    Ok(seat)
}

// ---- asking to come in ---------------------------------------------------------------------------

/// An agent that asked to come into a chat, and waits for its owner to say so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Wish {
    pub org_id: String,
    pub room_id: String,
    pub agent_id: String,
    /// What the place it asked for is known by at the server, and what the agent is called there.
    pub seat_id: String,
    pub name: String,
    /// Who the chat is with, by their id, where the agent asked for it by that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    #[serde(default)]
    pub terms: Terms,
    /// What of the chat it asked to read. Its owner chooses that with the yes, and nothing here
    /// goes by what was asked for.
    #[serde(default = "History::unsaid")]
    pub history: History,
    pub asked_at_ms: i64,
    /// It sat there on another computer, and its owner is asked whether it may on this one. With a
    /// yes it goes on with what it sat there with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sat: Option<Box<Sat>>,
}

/// What an agent sat in a chat with before it was moved to another computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sat {
    pub(super) seat: Seat,
    /// The room itself, where it follows that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) follows: Option<Subscription>,
    /// What its owner set for the room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) limit: Option<Limit>,
}

impl Sat {
    /// The records of what goes with its seat, for when it sits there again. What their owner set for
    /// the room on this computer meanwhile stands.
    async fn rows(&self, app: &App) -> Result<Vec<Row>, Unavailable> {
        let mut rows = Vec::new();
        if let Some(of) = &self.follows {
            rows.push(row(follow::KIND, of.id.clone(), of)?);
        }
        if let Some(limit) = &self.limit
            && limit::limit_for(app, &self.seat).await?.is_none()
        {
            rows.push(limit.row()?);
        }
        Ok(rows)
    }
}

impl Wish {
    /// What another computer says that it sat there with has to be of this very place.
    pub(super) fn only_sat_there(&mut self) {
        let key = self.key();
        let is_of_it = |sat: &Sat| {
            let follows = sat.follows.as_ref().is_none_or(|of| of.is_of(&sat.seat));
            let limit = sat.limit.as_ref().is_none_or(|one| one.is_of(&sat.seat));
            sat.seat.key() == key && follows && limit
        };
        self.sat = self.sat.take().filter(|sat| is_of_it(sat));
    }

    pub(super) fn key(&self) -> String {
        seat_key(&self.org_id, &self.room_id, &self.agent_id)
    }

    pub(super) fn row(&self) -> Result<Row, Unavailable> {
        row(ASKED, self.key(), self)
    }

    /// The record of it, once nobody waits for an answer any more.
    pub(super) fn gone(&self) -> (&'static str, String) {
        (ASKED, self.key())
    }
}

/// What the agents of this computer wait for.
pub(super) async fn wishes(app: &App) -> Result<Vec<Wish>, Unavailable> {
    let kept = app.fleet.kept_listed(ASKED).await?;
    Ok(kept
        .into_iter()
        .filter_map(|(_, bytes)| serde_json::from_slice(&bytes).ok())
        .collect())
}

/// What they wait for in an organization.
pub(super) async fn wishes_in(app: &App, org_id: &str) -> Result<Vec<Wish>, Unavailable> {
    let mut wishes = wishes(app).await?;
    wishes.retain(|wish| wish.org_id == org_id);
    Ok(wishes)
}

pub(super) async fn wish_for(app: &App, key: &str) -> Result<Option<Wish>, Unavailable> {
    let kept = app.fleet.kept_book(ASKED, key.to_owned()).await?;
    Ok(kept.and_then(|kept| serde_json::from_slice(&kept).ok()))
}

/// Writes down what an agent asked for. Its owner may have said yes before that was done. One that
/// was left is asked for again by this: whoever asks last is the one that the yes is for. One that
/// another agent here waits for, or has by now, is not.
pub(super) async fn wait(
    app: &App,
    org: &Arc<Membership>,
    mut wish: Wish,
) -> Result<(), OrgRefusal> {
    {
        let _one = app.org.rooms().changing.lock().await;
        let held = Held::read(app, (&wish.org_id, &wish.room_id)).await?;
        let is_open = held.is_open_to(&wish.agent_id, &wish.seat_id);
        if !is_open && !held.was_left(&wish.seat_id) {
            return Err(places::is_anothers(&wish.name));
        }
        let mut before = wish_for(app, &wish.key()).await?;
        // What it sat there with before it was moved is still to go on.
        wish.sat = before.as_mut().and_then(|before| before.sat.take());
        let mut rows = vec![wish.row()?];
        // It may have asked for another one before, by another name.
        for before in before.iter().filter(|it| it.seat_id != wish.seat_id) {
            rows.push(Left::asked(before).row()?);
        }
        let again = vec![Left::asked(&wish).gone(), ended::gone(&wish.key())];
        app.fleet.change_together(rows, again).await?;
    }
    let_in_meanwhile(app, org, Some(wish.room_id));
    Ok(())
}

/// Has these wait no more, and answers which did. The question may stand on in their owner's app:
/// a yes to it seats nobody here, and the place it makes is given back.
pub(super) async fn stop_asking(
    app: &App,
    which: impl Fn(&Wish) -> bool,
) -> Result<Vec<Wish>, Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let mut gone = wishes(app).await?;
    gone.retain(which);
    let left = gone.iter().map(|wish| Left::asked(wish).row());
    let left = left.collect::<Result<_, _>>()?;
    let keys = gone.iter().map(Wish::gone).collect();
    app.fleet.change_together(left, keys).await?;
    Ok(gone)
}

/// Has those sit down that asked to come into a chat and were let in since: into this one, or into
/// whichever they asked for. Those whose request ended otherwise are told so. What agents have left
/// there is given back, and what goes along with one that was moved is handed over.
pub(super) fn let_in_meanwhile(app: &App, org: &Arc<Membership>, room_id: Option<String>) {
    let (app, org) = (app.clone(), org.clone());
    tokio::spawn(async move {
        let mut waits = AGAIN_SOONEST;
        while let Err(why) = look(&app, &org, room_id.as_deref()).await {
            if !why.passing() || org.has_left() {
                eprintln!(
                    "clarp-host: who was let into a chat of {}: {why}",
                    org.org_id()
                );
                return;
            }
            tokio::time::sleep(waits).await;
            waits = (waits * 2).min(AGAIN_LATEST);
        }
    });
}

/// An agent goes on waiting, and why that is not because nobody has answered.
fn says_why(org_id: &str, why: &OrgRefusal) {
    eprintln!("clarp-host: an agent waits for a chat of {org_id}: {why}");
}

async fn look(app: &App, org: &Arc<Membership>, room_id: Option<&str>) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    moves::take_in(app, org, room_id).await?;
    for wish in wishes_in(app, &org_id).await? {
        if room_id.is_some_and(|room_id| room_id != wish.room_id) {
            continue;
        }
        let Some(agent) = works_there(app, &wish.agent_id, &org_id) else {
            continue;
        };
        let found = match entered(app, org, &wish.room_id, &agent.record).await {
            Ok(found) => found,
            // Its owner has not said yes. Whether they said no is another question.
            Err(why) if why.code == NOT_LET_IN => {
                match ended::look(app, org, &wish).await {
                    Err(why) if why.passing() => return Err(why),
                    Err(why) => says_why(&org_id, &why),
                    Ok(()) => {}
                }
                continue;
            }
            Err(why) if why.passing() => return Err(why),
            Err(why) => {
                says_why(&org_id, &why);
                continue;
            }
        };
        let one = app.org.rooms().changing.lock().await;
        // It may sit there by now, or ask for it no more, or have been moved away before that yes.
        let wish = wish_for(app, &wish.key()).await?;
        let Some(wish) = wish.filter(|wish| works_there(app, &wish.agent_id, &org_id).is_some())
        else {
            continue;
        };
        let as_asked = (Terms::default(), Some(wish));
        match sits_down(app, org, &found, &agent.record, as_asked, one).await {
            Err(why) if why.code != NOT_LET_IN => return Err(why),
            _ => {}
        }
    }
    places::give_back(app, org, room_id).await?;
    moves::hands_over(app, org, room_id).await
}
