//! Whose place in a chat between two people each one is.
//!
//! An organization's server lets an agent in by the name it has then, and knows it by that for as
//! long as it sits there. Here it may be called otherwise by now, and another one may have its
//! name. So a place belongs to the agent that has it, or that asked for it, by what the server
//! knows the place by. By its name an agent gets only one that nobody here has yet: so one comes
//! in that its owner let in without being asked. One that its agent has left is nobody's, and is
//! given back: the server would keep it for whoever has the name next.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::chats::Whom;
use super::sit::{self, Wish};
use super::two::{self, LetIn};
use super::{Row, Seat, moves, row, seats, seats_in};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::kept::{Key, Kind, fits};
use crate::org::members::{Joined, Membership, Orgs};
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// The kind that places are kept under that were left, one record for each.
const LEFT: &str = "org-room-left";
pub(super) const KEPT: Kind = Kind::book(LEFT, Key::Plain, fits::<Left>).when_read();

/// The places in a chat that agents of this computer have, as its server tells of them.
pub(super) struct Places {
    here: Vec<LetIn>,
    /// It is known what this computer is known by there. Where it is not, some of these may be
    /// another computer's of the same member, with an agent of the same name.
    are_ours: bool,
}

impl Places {
    /// The place of an agent: the one that it has here or asked for, whatever it is called by now,
    /// or else one by its name.
    pub(super) fn of(&self, agent: &AgentRecord, held: &Held) -> Option<&LetIn> {
        let has = |place: &&LetIn| held.has(&agent.agent_id, &place.seat_id);
        let by_name = |place: &&LetIn| {
            self.are_ours && place.name == agent.persona && !held.knows(&place.seat_id)
        };
        let mut here = self.here.iter();
        here.find(has).or_else(|| self.here.iter().find(by_name))
    }
}

/// Who of this computer was let into this chat. `None`: its server does not have anybody let in.
/// Blocks.
pub(super) fn let_in(
    (orgs, org): (&Orgs, &Membership),
    room_id: &str,
) -> Result<Option<Places>, OrgRefusal> {
    if !org.card()?.dms {
        return Ok(None);
    }
    let server = org.server();
    known_as(orgs, org)?;
    let said = match server.get(&format!("/v1/rooms/{room_id}/agents")) {
        // A computer without an agent in there may not even ask.
        Err(why) if why.code == "room_forbidden" => json!({ "agents": [] }),
        said => said?,
    };
    let places = said["agents"].as_array();
    let places = places.ok_or_else(|| OrgRefusal::unreadable(server.base()))?;
    let joined = org.joined();
    let here = places.iter().filter(|place| is_ours(place, &joined));
    Ok(Some(Places {
        here: here.filter_map(LetIn::read).collect(),
        are_ours: joined.host_id.is_some(),
    }))
}

/// What this computer is known by at an organization's server. Blocks.
pub(super) fn known_as(orgs: &Orgs, org: &Membership) -> Result<Option<String>, OrgRefusal> {
    // One that was joined earlier did not keep that, and the one that the Host was started for is
    // known anew with each start.
    if org.joined().host_id.is_none() {
        orgs.is_called(org, &org.server().get("/v1/me")?)?;
    }
    Ok(org.joined().host_id)
}

/// Whether an agent of this computer may have this place. Another computer of the same member's
/// may have an agent of the same name.
fn is_ours(place: &Value, joined: &Joined) -> bool {
    let here = |host: &str| place["host_id"] == host;
    place["state"] == "active"
        && place["owner_user_id"] == joined.user_id.as_str()
        && joined.host_id.as_deref().is_none_or(here)
}

// ---- who has which -------------------------------------------------------------------------------

/// The places in a chat that are known here, each with the agent that has it or asked for it.
/// Nobody has one that was left, or that is on its way to another computer.
pub(super) struct Held(BTreeMap<String, Option<String>>);

impl Held {
    pub(super) async fn read(
        app: &App,
        (org_id, room_id): (&str, &str),
    ) -> Result<Self, Unavailable> {
        let left = left_in(app, org_id).await?.into_iter();
        let left = left.filter(|left| left.room_id == room_id);
        let mut held: BTreeMap<_, _> = left.map(|left| (left.seat_id, None)).collect();
        held.extend(moves::places_in(app, (org_id, room_id)).await?);
        let asked = sit::wishes_in(app, org_id).await?.into_iter();
        let asked = asked.filter(|wish| wish.room_id == room_id);
        held.extend(asked.map(|wish| (wish.seat_id, Some(wish.agent_id))));
        for seat in seats_in(app, org_id, room_id).await? {
            held.extend(seat.let_in.map(|it| (it.seat_id, Some(seat.agent_id))));
        }
        Ok(Self(held))
    }

    fn knows(&self, seat_id: &str) -> bool {
        self.0.contains_key(seat_id)
    }

    fn has(&self, agent_id: &str, seat_id: &str) -> bool {
        let holder = self.0.get(seat_id).and_then(Option::as_deref);
        holder == Some(agent_id)
    }

    /// Whether this agent can get this place: it is its own, or nobody has had it here.
    pub(super) fn is_open_to(&self, agent_id: &str, seat_id: &str) -> bool {
        self.has(agent_id, seat_id) || !self.knows(seat_id)
    }

    /// Whether an agent of this computer has left this place, and its server has it still.
    pub(super) fn was_left(&self, seat_id: &str) -> bool {
        self.0.get(seat_id).is_some_and(Option::is_none)
    }
}

/// By which name an agent asks for a place: the one it has in that chat already, if it has a place
/// there or asked for one, and otherwise the one it has here. Where that is another one's in there
/// nothing is asked: the owner would say yes to the other one.
pub(super) async fn asks_as(
    app: &App,
    org: &Arc<Membership>,
    agent: &AgentRecord,
    whom: &Whom,
) -> Result<String, OrgRefusal> {
    let org_id = org.org_id();
    let asked = sit::wishes_in(app, &org_id).await?.into_iter();
    let asked = asked.map(|wish| (wish.agent_id, wish.name, wish.room_id, wish.with));
    let sits = seats(app).await?.into_iter();
    let sits = sits.filter(|seat| seat.org_id == org_id);
    let sits = sits.filter_map(|it| Some((it.agent_id, it.let_in?.name, it.room_id, None)));
    // Most are called there what they are called here, and in most chats nobody else is.
    let mut names: Vec<_> = asked
        .chain(sits)
        .filter(|(id, name, ..)| (*id == agent.agent_id) != (*name == agent.persona))
        .collect();
    let room_id = match whom {
        _ if names.is_empty() => None,
        Whom::Room(room_id) => Some(room_id.clone()),
        Whom::Person(with) => {
            let mut asked = names.iter().filter(|(.., of)| of.as_ref() == Some(with));
            match asked.next() {
                Some((_, _, room_id, _)) => Some(room_id.clone()),
                None => {
                    let (of, with) = (org.clone(), with.clone());
                    beside(move || two::chat_with(&of, &with)).await?
                }
            }
        }
    };
    names.retain(|(_, _, there, _)| Some(there) == room_id.as_ref());
    match names.iter().find(|(id, ..)| *id == agent.agent_id) {
        Some((_, name, ..)) => Ok(name.clone()),
        None if names.is_empty() => Ok(agent.persona.clone()),
        None => Err(is_anothers(&agent.persona)),
    }
}

pub(super) fn is_anothers(name: &str) -> OrgRefusal {
    let why = format!(
        "In that chat {name} is another agent of this computer: one that sits there, or that \
         asked to come in. Give this one another name and ask again: pod-admin agent rename."
    );
    OrgRefusal::new(409, "agent_name_taken", why)
}

// ---- places that were left -----------------------------------------------------------------------

/// A place that its agent has left here, for as long as its server may have it still.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Left {
    pub org_id: String,
    pub room_id: String,
    pub seat_id: String,
}

impl Left {
    /// The place that lets an agent sit where it sits. `None`: nobody had to let it in.
    pub(super) fn seat(seat: &Seat) -> Option<Self> {
        Some(Self {
            org_id: seat.org_id.clone(),
            room_id: seat.room_id.clone(),
            seat_id: seat.let_in.as_ref()?.seat_id.clone(),
        })
    }

    /// The one that an agent asked for.
    pub(super) fn asked(wish: &Wish) -> Self {
        Self {
            org_id: wish.org_id.clone(),
            room_id: wish.room_id.clone(),
            seat_id: wish.seat_id.clone(),
        }
    }

    fn key(&self) -> String {
        format!("{}/{}/{}", self.org_id, self.room_id, self.seat_id)
    }

    /// Where its server has it.
    pub(super) fn path(&self) -> String {
        format!("/v1/rooms/{}/agents/{}", self.room_id, self.seat_id)
    }

    pub(super) fn is_in(&self, org_id: &str, room_id: &str) -> bool {
        self.org_id == org_id && self.room_id == room_id
    }

    /// The record of it. It is written in the same change that takes the place from its agent.
    pub(super) fn row(&self) -> Result<Row, Unavailable> {
        row(LEFT, self.key(), self)
    }

    /// The same record, once its server has the place no more or somebody asks for it again.
    pub(super) fn gone(&self) -> (&'static str, String) {
        (LEFT, self.key())
    }
}

async fn left_in(app: &App, org_id: &str) -> Result<Vec<Left>, Unavailable> {
    let kept = app.fleet.kept_listed(LEFT).await?.into_iter();
    let left = kept.filter_map(|(_, bytes)| serde_json::from_slice::<Left>(&bytes).ok());
    Ok(left.filter(|left| left.org_id == org_id).collect())
}

/// Gives back what agents of this computer have left: in this chat, or anywhere in the
/// organization. What its server does not take back now is given back when the chat is looked at
/// the next time.
pub(super) async fn give_back(
    app: &App,
    org: &Membership,
    room_id: Option<&str>,
) -> Result<(), OrgRefusal> {
    for left in left_in(app, &org.org_id()).await? {
        if room_id.is_some_and(|room_id| room_id != left.room_id) {
            continue;
        }
        let (server, id, path) = (org.server(), &left.room_id, left.path());
        match beside(move || server.delete(&path)).await {
            Ok(_) => {}
            // It has no such place any more.
            Err(why) if why.status == 404 => {}
            Err(why) if why.passing() => return Err(why),
            // An older server takes back nothing that was only asked for from a computer that has
            // no agent in that chat.
            Err(why) if why.code == "room_forbidden" => continue,
            Err(why) => {
                eprintln!("clarp-host: an agent left the chat {id}, which has it still: {why}");
                continue;
            }
        }
        let (kind, key) = left.gone();
        app.fleet.keep(kind, key, None).await?;
    }
    Ok(())
}

/// This computer left the organization: nothing is given back there any more.
pub(super) async fn forget(app: &App, org_id: &str) -> Result<(), Unavailable> {
    let left = left_in(app, org_id).await?;
    let gone = left.iter().map(Left::gone).collect();
    app.fleet.change_together(Vec::new(), gone).await
}
