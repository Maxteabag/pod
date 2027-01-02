//! The agents of this computer that sit in an organization's rooms.
//!
//! A room is followed over its server's stream for as long as an agent sits in it ([`stream`]).
//! Each message is checked against the organization's signature before anything reads it, and
//! what an agent does about it is the room's memory's to say ([`clarp_org::RoomMemory`]). An
//! answer is made in a turn that has nothing to act with ([`turn`]): the agent's own
//! conversation, its tools and its folder are no part of it. What somebody in the room wants
//! beyond that is put to the owner in private ([`approval`]).

pub(super) mod acts;
pub(crate) mod approval;
mod calls;
mod chats;
mod ended;
mod files;
pub(in crate::org) mod full_access;
mod history;
mod limit;
pub(super) mod mind;
pub(crate) mod moves;
mod older;
mod places;
mod post;
pub(crate) mod rehearsal;
mod routes;
mod say;
mod sit;
mod stream;
pub(super) mod turn;
mod turns;
mod two;
mod working;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use clarp_org::{DEFAULT_MAX_HOPS, RoomMemory, Wake};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) use calls::deleted as deleted_of_a_call;
pub(super) use ended::End;
pub(super) use limit::allows_more;
pub(in crate::org) use mind::can_sit;
pub(super) use post::Post;
pub(crate) use routes::{routes, seated};
pub(super) use sit::Wish;
pub(crate) use sit::may_sit;
pub(super) use stream::{AGAIN_LATEST, AGAIN_SOONEST, SILENT_MOST};
pub(super) use turns::Pace;
use turns::{ToAnswer, Turns};
pub(crate) use two::LetIn;
pub(super) use two::{History, is_between_two, may_put_into, other_of};

use super::audit::{self, Entry};
use super::follow;
use super::members::{Joined, Membership};
use super::server::{OrgRefusal, Server};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};

/// The kind the seats are kept under, one record for each.
const SEATS: &str = "org-room-seats";

/// What the rooms keep, declared once (`kept.rs`).
pub(crate) const KEPT: &[crate::kept::Kind] = &[
    crate::kept::Kind::book(SEATS, crate::kept::Key::Plain, crate::kept::fits::<Seat>).when_read(),
    sit::KEPT,
    ended::KEPT,
    places::KEPT,
    limit::KEPT,
    moves::KEPT_WENT,
    moves::KEPT_CAME,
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
    /// It is a chat between two people: what is said and kept there stays with the two.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dm: bool,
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
    /// When it sat down. Nothing here goes by it. An older Host does not read a seat without it.
    pub seated_at_ms: i64,
    /// What let it into a chat between two people, where its server says who is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub let_in: Option<LetIn>,
    #[serde(default)]
    pub memory: RoomMemory,
}

fn most_hops() -> u64 {
    DEFAULT_MAX_HOPS
}

/// A record as it is kept: of which kind, under which key, and what it says.
type Row = (&'static str, String, Vec<u8>);

fn row(kind: &'static str, key: String, it: &impl Serialize) -> Result<Row, Unavailable> {
    let bytes = serde_json::to_vec(it).map_err(|why| Unavailable::new(why.to_string()))?;
    Ok((kind, key, bytes))
}

impl Seat {
    pub(crate) fn key(&self) -> String {
        seat_key(&self.org_id, &self.room_id, &self.agent_id)
    }

    /// Takes in how its room stands now, and what let the agent into it, where somebody did.
    fn takes(&mut self, room: &Value, joined: &Joined, let_in: Option<LetIn>) {
        self.dm = two::is_chat(room);
        let name = match &let_in {
            Some(_) => two::called(room, joined),
            None => room["name"].as_str().map(str::to_owned),
        };
        if let Some(name) = name {
            self.room_name = name;
        }
        self.group_slug = room["group_slug"].as_str().map(str::to_owned);
        self.max_hops = room["max_hops"].as_u64().unwrap_or(self.max_hops);
        if let Some(let_in) = &let_in {
            self.memory.after_seq = self.memory.after_seq.max(let_in.after_seq);
            // What it may not read is not answered either, where it was asked that before.
            self.memory.has_read(let_in.after_seq);
        }
        self.let_in = let_in;
    }

    /// The last message there that is not for its agent to read.
    fn reads_after(&self) -> u64 {
        self.let_in.as_ref().map_or(0, |let_in| let_in.after_seq)
    }

    /// What of a chat its agent was let read. `None`: nobody had to let it in.
    pub(crate) fn history(&self) -> Option<History> {
        self.let_in.as_ref().map(|let_in| let_in.history)
    }

    /// From when on its agent reads what is put into the room: files, artifacts and calls. Where
    /// nobody had to let it in, that is all of it, as it is with what is said there.
    pub(super) fn reads_since(&self) -> i64 {
        self.let_in.as_ref().map_or(0, |let_in| let_in.since_ms)
    }

    /// What its agent is called in the room. Where somebody had to let it in, that is what it was
    /// called then: the others see it by that, and its server lets it speak by no other name.
    pub(super) fn name_of<'a>(&'a self, agent: &'a AgentRecord) -> &'a str {
        let let_in = self.let_in.as_ref();
        let_in.map_or(&agent.persona, |let_in| &let_in.name)
    }

    /// What the agent is mentioned by: its name, its name as one word, its session, what it is
    /// called there where that is something else, and what it was given for this room.
    fn mentioned_by(&self, agent: &AgentRecord) -> Vec<String> {
        let as_word = |name: &str| name.split_whitespace().collect::<Vec<_>>().join("-");
        let mut names = vec![
            agent.persona.clone(),
            as_word(&agent.persona),
            agent.session.clone(),
        ];
        let there = self.name_of(agent);
        if there != agent.persona {
            names.extend([there.to_owned(), as_word(there)]);
        }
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

pub(super) fn no_such_room() -> OrgRefusal {
    OrgRefusal::new(404, "room_not_found", "There is no such room.")
}

/// A room of this member's, as its server lists it to this computer. One that is not is refused.
pub(super) fn known(server: &Server, room_id: &str) -> Result<Value, OrgRefusal> {
    stream::room(server, room_id)?.ok_or_else(no_such_room)
}

/// What each of these rooms is called. `None`: this member is not in it. Blocks.
pub(super) fn called(
    server: &Server,
    room_ids: &[String],
) -> Result<Vec<Option<String>>, OrgRefusal> {
    if room_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rooms = stream::rooms(server)?;
    let called = |id: &String| {
        let room = rooms.iter().find(|room| room["room_id"] == **id)?;
        room["name"].as_str().map(str::to_owned)
    };
    Ok(room_ids.iter().map(called).collect())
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

/// The seat of an agent in a room, where it has one.
pub(super) async fn seat_in(
    app: &App,
    org_id: &str,
    room_id: &str,
    agent_id: &str,
) -> Result<Option<Seat>, Unavailable> {
    held_seat(app, &seat_key(org_id, room_id, agent_id)).await
}

/// A seat as it stands now, by its key.
async fn held_seat(app: &App, key: &str) -> Result<Option<Seat>, Unavailable> {
    let kept = app.fleet.kept_book(SEATS, key.to_string()).await?;
    Ok(kept.and_then(|kept| serde_json::from_slice(&kept).ok()))
}

/// The agent of a seat, where it can hear the room.
fn present(app: &App, seat: &Seat) -> Option<Arc<Member>> {
    works_there(app, &seat.agent_id, &seat.org_id)
}

/// An agent, where something in this organization can wake it: it was neither put away nor moved to
/// another computer, and works for the organization still.
pub(super) fn works_there(app: &App, agent_id: &str, org_id: &str) -> Option<Arc<Member>> {
    belongs_there(app, agent_id, org_id).filter(|agent| !is_away(agent))
}

/// The same, also where nothing wakes it now.
fn belongs_there(app: &App, agent_id: &str, org_id: &str) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    let agent = directory.member_by_id(agent_id)?;
    let record = &agent.record;
    let works = app.org.works_for(record.org_id.as_deref(), org_id);
    (record.deleted_at_ms.is_none() && works).then(|| agent.clone())
}

/// Whether an agent was put away, or moved to another computer, and is not back.
fn is_away(agent: &Member) -> bool {
    agent.record.archived_at_ms.is_some() || agent.agent.require_here().is_err()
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
    let (kind, key, bytes) = row(SEATS, seat.key(), seat)?;
    app.fleet.keep(kind, key, Some(bytes)).await
}

/// Who is let into this chat between two people is another than before, or, where none is named, of
/// any: that is looked at anew. Who asked to come in and was let in sits down there.
pub(super) fn agents_changed(app: &App, org: &Arc<Membership>, room_id: Option<&str>) {
    match room_id {
        Some(room_id) => stream::look_again(app, &org.org_id(), room_id),
        // The one a Host was started for may have become known to it since its start.
        None => follow_rooms(app, Some(org.org_id())),
    }
    sit::let_in_meanwhile(app, org, room_id.map(str::to_owned));
}

/// Why somebody sits in a room no more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goes {
    /// It leaves. Who let it in is to hear that: until then its place is one that was left.
    Away,
    /// It was sent away there.
    SentAway,
}

/// Takes seats away, and ends what their agents were answering and what the room still wanted
/// of their owner.
async fn unseat(
    app: &App,
    why: Goes,
    gone: impl Fn(&Seat) -> bool,
) -> Result<Vec<Seat>, Unavailable> {
    let bridge = app.org.rooms();
    let gone: Vec<Seat> = {
        let _one = bridge.changing.lock().await;
        let gone: Vec<Seat> = seats(app)
            .await?
            .into_iter()
            .filter(|seat| gone(seat))
            .collect();
        let left = gone.iter().filter(|_| why == Goes::Away);
        let left = left.filter_map(places::Left::seat).map(|left| left.row());
        let left = left.collect::<Result<_, _>>()?;
        let keys = gone.iter().map(|seat| (SEATS, seat.key())).collect();
        app.fleet.change_together(left, keys).await?;
        gone
    };
    no_longer_sit(app, &gone).await?;
    Ok(gone)
}

/// These seats are taken no more: what their agents were answering is over, with what the rooms
/// still wanted of their owner and what was followed there.
async fn no_longer_sit(app: &App, gone: &[Seat]) -> Result<(), Unavailable> {
    for seat in gone {
        full_access::withdraw_waiting(app, &seat.org_id, Some(&seat.key())).await;
        app.org.rooms().turns.halt(&seat.key());
        let there = serde_json::json!({ "org_id": seat.org_id, "room_id": seat.room_id });
        approval::take_back(app, &seat.agent_id, approval::ROOM, there).await;
    }
    follow::unseated(app, gone).await
}

/// This computer left the organization: nobody sits in its rooms any more, waits to come into one,
/// or follows anything there.
pub(super) async fn left(app: &App, org_id: &str) -> Result<(), OrgRefusal> {
    sit::stop_asking(app, |wish| wish.org_id == org_id).await?;
    ended::forget(app, |ended| ended.org_id == org_id).await?;
    unseat(app, Goes::Away, |seat| seat.org_id == org_id).await?;
    places::forget(app, org_id).await?;
    moves::forget(app, org_id).await?;
    limit::forget(app, org_id).await?;
    follow::left(app, org_id).await?;
    audit::forget(app, org_id).await?;
    Ok(())
}

/// An agent works for `now` from here on: it sits in no other organization's rooms, and waits to
/// come into none.
pub(super) async fn moved(app: &App, agent_id: &str, now: Option<&str>) -> Result<(), Unavailable> {
    leaves(app, agent_id, |org_id| !app.org.works_for(now, org_id)).await
}

/// An agent was deleted: it sits in no room any more, waits to come into none, and follows nothing.
/// Whoever has its name next has none of its places by that.
pub(crate) async fn deleted(app: &App, agent_id: &str) -> Result<(), Unavailable> {
    leaves(app, agent_id, |_| true).await?;
    follow::moved(app, agent_id, None).await
}

/// These agents were put away, each at its time. What they had asked to come into by then they ask
/// for no more, and their owner reads that in their chats. Where they sit they sit on, and answer
/// again what is asked there once they are taken back.
pub(crate) async fn put_away(app: &App, since: &HashMap<String, i64>) -> Result<(), Unavailable> {
    let by_then = |wish: &sit::Wish| {
        let since = since.get(&wish.agent_id);
        since.is_some_and(|since| wish.asked_at_ms <= *since)
    };
    let asked = sit::stop_asking(app, by_then).await?;
    let app = app.clone();
    // Nobody waits for their servers to hear of it.
    tokio::spawn(async move {
        let orgs: BTreeSet<&String> = asked.iter().map(|wish| &wish.org_id).collect();
        for org in orgs.into_iter().filter_map(|org_id| app.org.reach(org_id)) {
            sit::let_in_meanwhile(&app, &org, None);
        }
        for wish in &asked {
            ended::put_away(&app, wish).await;
        }
    });
    Ok(())
}

/// This agent was moved to another computer, or put away, and is back. What came meanwhile of what
/// it asked to come into, and of what it follows, is looked at now.
pub(crate) async fn is_back(app: &App, agent_id: &str) {
    let looked = async {
        let asked = sit::wishes(app).await?.into_iter();
        let asked = asked.filter(|wish| wish.agent_id == agent_id);
        let orgs: BTreeSet<String> = asked.map(|wish| wish.org_id).collect();
        for org in orgs.iter().filter_map(|org_id| app.org.reach(org_id)) {
            sit::let_in_meanwhile(app, &org, None);
        }
        follow::is_back(app, agent_id).await
    };
    if let Err(why) = looked.await {
        eprintln!(
            "clarp-host: what came while agent {agent_id} was away is looked at later: {}",
            why.0
        );
    }
}

/// Takes an agent out of the rooms of these organizations. Nobody waits for their servers to hear
/// of it.
async fn leaves(app: &App, agent_id: &str, of: impl Fn(&str) -> bool) -> Result<(), Unavailable> {
    let asked = sit::stop_asking(app, |wish| wish.agent_id == agent_id && of(&wish.org_id));
    let asked = asked.await?.into_iter().map(|wish| wish.org_id);
    ended::forget(app, |ended| ended.agent_id == agent_id && of(&ended.org_id)).await?;
    let sat = unseat(app, Goes::Away, |seat| {
        seat.agent_id == agent_id && of(&seat.org_id)
    });
    let sat = sat.await?.into_iter().map(|seat| seat.org_id);
    let came = moves::leaves(app, agent_id, &of).await?;
    for org_id in asked.chain(sat).chain(came).collect::<BTreeSet<_>>() {
        if let Some(org) = app.org.reach(&org_id) {
            sit::let_in_meanwhile(app, &org, None);
        }
    }
    Ok(())
}

/// These are not let into their chat any more, as its server says: they sit there no longer. One
/// that was let in anew meanwhile does.
async fn sent_away(app: &App, seats: Vec<Seat>) -> Result<(), Unavailable> {
    let is_it = |gone: &Seat, seat: &Seat| gone.key() == seat.key() && gone.let_in == seat.let_in;
    let gone = unseat(app, Goes::SentAway, |seat| {
        seats.iter().any(|gone| is_it(gone, seat))
    })
    .await?;
    for seat in &gone {
        let entry = Entry::by_hand("stopped", &seat.room_id, "it was sent away from the chat");
        audit::note(app, &seat.org_id, entry.agent(&seat.agent_id)).await;
    }
    Ok(())
}

/// The seats in an organization that somebody is told of: all of them for the owner. To an agent
/// that a chat between two people is there at all is said once it sits in it.
pub(super) async fn told_to(
    app: &App,
    org_id: &str,
    agent_id: Option<&str>,
) -> Result<Vec<Seat>, Unavailable> {
    let mut all = seats(app).await?;
    all.retain(|seat| seat.org_id == org_id);
    let Some(agent_id) = agent_id else {
        return Ok(all);
    };
    let its_own: Vec<String> = all
        .iter()
        .filter(|seat| seat.agent_id == agent_id)
        .map(|seat| seat.room_id.clone())
        .collect();
    all.retain(|seat| !seat.dm || its_own.contains(&seat.room_id));
    Ok(all)
}

/// Follows every room an agent of this computer sits in.
pub fn start(app: &App) {
    follow_rooms(app, None);
}

/// Follows the rooms that an agent of this computer sits in and that nobody hears yet: those of
/// this organization, or of any.
fn follow_rooms(app: &App, org_id: Option<String>) {
    let app = app.clone();
    tokio::spawn(async move {
        match seats(&app).await {
            Ok(mut seats) => {
                seats.retain(|seat| org_id.as_ref().is_none_or(|of| *of == seat.org_id));
                for seat in seats {
                    if !stream::is_followed(&app, &seat.org_id, &seat.room_id) {
                        stream::follow(&app, &seat.org_id, &seat.room_id);
                    }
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
    turns: Turns,
    signs: Arc<working::Signs>,
    full_access: full_access::Waiting,
    unsure: post::Unsure,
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
