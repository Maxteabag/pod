//! What an agent has in its organizations goes along with it to another computer of its owner's.
//!
//! An agent that was moved answers only where it lives. So that nobody is asked again, it takes
//! along where it sits, with what it remembers of each room; what it asked to come into; what it
//! follows; and where it shares what it made. A place in a chat between two people is its server's
//! to hand over: for the computer that has it, and only to one of the same member's.
//!
//! What goes is taken from the agent and written down in one change, and stays written down for as
//! long as the agent is away. So whoever moves it can ask once more what that was, and can take the
//! move back: that is the same move the other way. What comes is written down as well, and is the
//! agent's once the server says that the place is this computer's. A computer that stops in between
//! goes on from there. What the agent was asked goes along unanswered, and what has its answer in
//! the room is not answered again.

mod coming;
mod going;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use clarp_org::OrgLink;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub(super) use coming::take_in;
pub(crate) use coming::{comes, is_copied, lives_here};
pub(super) use going::hands_over;
pub(crate) use going::{goes, goes_to};

use super::limit::{self, Limit};
use super::places::{self, Left};
use super::sit::{self, Wish};
use super::{Row, SEATS, Seat, row, seats, valid_room_id};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::Member;
use crate::kept::{Key, Kind, fits};
use crate::org::artifacts;
use crate::org::follow::{self, Subscription};
use crate::org::members::Membership;
use crate::org::routes::beside;

/// The kinds these are kept under, one record for each agent: of one that went to another computer,
/// and of one that came here.
const WENT: &str = "org-agent-went";
const CAME: &str = "org-agent-came";
pub(super) const KEPT_WENT: Kind = Kind::book(WENT, Key::Plain, fits::<Went>).when_read();
pub(super) const KEPT_CAME: Kind = Kind::book(CAME, Key::Plain, fits::<Came>).when_read();

/// What an agent has in its organizations.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Along {
    /// Who its owner is in each of these organizations. It goes along to the same member only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    whose: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    seats: Vec<Seat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asked: Vec<Wish>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    follows: Vec<Subscription>,
    /// Where its artifacts are shared, by their ids.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    links: BTreeMap<String, OrgLink>,
    /// How much their owner lets agents answer in the rooms that it sits in, where they set that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    limits: Vec<Limit>,
    /// How often they let what it follows give it a turn, and how long agents go on there among
    /// themselves, where they set that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paces: Vec<follow::Limit>,
    /// The places among these that their server may still have as the other computer's, by their
    /// ids. What it says of the others is final. `None`: the other computer has not let go yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    late: Option<BTreeSet<String>>,
}

impl Along {
    fn is_empty(&self) -> bool {
        let places = self.seats.is_empty() && self.asked.is_empty();
        let follows = self.follows.is_empty() && self.paces.is_empty();
        places && follows && self.links.is_empty()
    }

    /// Only what is in these organizations.
    fn only_in(&mut self, is_one: impl Fn(&str) -> bool) {
        self.seats.retain(|seat| is_one(&seat.org_id));
        self.asked.retain(|wish| is_one(&wish.org_id));
        self.follows.retain(|of| is_one(&of.org_id));
        self.links.retain(|_, link| is_one(&link.org_id));
        self.paces.retain(|pace| is_one(&pace.org_id));
        self.only_their_limits();
    }

    /// The limits of other rooms than it sits in are not its.
    fn only_their_limits(&mut self) {
        let Self { seats, limits, .. } = self;
        limits.retain(|limit| seats.iter().any(|seat| limit.is_of(seat)));
    }

    /// What another computer told, as far as it can be this agent's here.
    fn read(mut self, app: &App, agent_id: &str) -> Self {
        self.only_of(agent_id);
        let whose = std::mem::take(&mut self.whose);
        self.only_in(|org_id| {
            let here = app.org.reach(org_id).map(|org| org.joined().user_id);
            here.is_some_and(|here| whose.get(org_id) == Some(&here))
        });
        self
    }

    /// The same for another computer to read.
    fn told(mut self, app: &App) -> Self {
        let whose = self.orgs().into_iter().filter_map(|org_id| {
            let user_id = app.org.reach(&org_id)?.joined().user_id;
            Some((org_id, user_id))
        });
        self.whose = whose.collect();
        self
    }

    /// Only the places that a server hands over.
    fn only_places(mut self) -> Self {
        self.seats.retain(|seat| seat.let_in.is_some());
        Self {
            seats: self.seats,
            asked: self.asked,
            ..Self::default()
        }
    }

    /// Only what can be this agent's.
    fn only_of(&mut self, agent_id: &str) {
        // What a server knows a place by stands in an address, as a room's id does.
        let is_known = |place: Left| valid_room_id(&place.seat_id);
        self.seats.retain(|seat| {
            let is_its = seat.agent_id == agent_id && valid_room_id(&seat.room_id);
            is_its && Left::seat(seat).is_none_or(is_known)
        });
        self.asked.retain(|wish| {
            let is_its = wish.agent_id == agent_id && valid_room_id(&wish.room_id);
            is_its && is_known(Left::asked(wish))
        });
        for wish in &mut self.asked {
            wish.only_sat_there();
        }
        self.follows.retain(|of| of.agent_id == agent_id);
        self.paces.retain(|pace| pace.agent_id == agent_id);
        self.only_their_limits();
    }

    fn orgs(&self) -> BTreeSet<String> {
        let seats = self.seats.iter().map(|seat| &seat.org_id);
        let asked = self.asked.iter().map(|wish| &wish.org_id);
        let follows = self.follows.iter().map(|of| &of.org_id);
        let links = self.links.values().map(|link| &link.org_id);
        let paces = self.paces.iter().map(|pace| &pace.org_id);
        let all = seats.chain(asked).chain(follows).chain(links).chain(paces);
        all.cloned().collect()
    }

    /// Its places in chats between two people, which a server has to hand over, and those it asked
    /// for.
    fn places(&self) -> impl Iterator<Item = Left> {
        let seats = self.seats.iter().filter_map(Left::seat);
        seats.chain(self.asked.iter().map(Left::asked))
    }

    /// What the other one has beside this. In one room an agent has one place, and has asked for
    /// none where it has one.
    fn filled_up(mut self, other: Self) -> Self {
        let seats = self.seats.iter().map(Seat::key);
        let here: BTreeSet<String> = seats.chain(self.asked.iter().map(Wish::key)).collect();
        let Self {
            seats,
            asked,
            follows,
            links,
            limits,
            paces,
            whose: _,
            late: _,
        } = other;
        self.seats
            .extend(seats.into_iter().filter(|it| !here.contains(&it.key())));
        self.asked
            .extend(asked.into_iter().filter(|it| !here.contains(&it.key())));
        for of in follows {
            if self.follows.iter().all(|known| known.id != of.id) {
                self.follows.push(of);
            }
        }
        for (artifact_id, link) in links {
            self.links.entry(artifact_id).or_insert(link);
        }
        for limit in limits {
            if self.limits.iter().all(|known| known.key() != limit.key()) {
                self.limits.push(limit);
            }
        }
        for pace in paces {
            if !self.paces.iter().any(|set| set.is_for_the_same_as(&pace)) {
                self.paces.push(pace);
            }
        }
        self.only_their_limits();
        self
    }

    /// What whoever moves the agent is told of one of these places.
    fn called(&self, seat_id: &str) -> Option<Value> {
        let seat = |it: &&Seat| it.let_in.as_ref().is_some_and(|it| it.seat_id == seat_id);
        if let Some(seat) = self.seats.iter().find(seat) {
            let (org_id, room_id) = (&seat.org_id, &seat.room_id);
            return Some(json!({
                "org_id": org_id, "room_id": room_id, "room": seat.room_name, "asked": false,
            }));
        }
        let wish = self.asked.iter().find(|it| it.seat_id == seat_id)?;
        let (org_id, room_id, sat) = (&wish.org_id, &wish.room_id, wish.sat.as_deref());
        let room = sat.map(|sat| &sat.seat.room_name);
        Some(json!({
            "org_id": org_id, "room_id": room_id, "room": room, "asked": sat.is_none(),
        }))
    }

    /// Takes this place out, and with it what the agent follows of its room. Answers the records
    /// of that, as they are kept where the agent has it.
    fn without(&mut self, place: &Left) -> Result<Vec<Row>, Unavailable> {
        let mut rows = Vec::new();
        let is_it = |seat: &mut Seat| Left::seat(seat).as_ref() == Some(place);
        for seat in self.seats.extract_if(.., is_it) {
            for of in self.follows.extract_if(.., |of| of.is_of(&seat)) {
                rows.push(row(follow::KIND, of.id.clone(), &of)?);
            }
            rows.push(row(SEATS, seat.key(), &seat)?);
        }
        for wish in self.asked.extract_if(.., |it| Left::asked(it) == *place) {
            rows.push(wish.row()?);
        }
        self.only_their_limits();
        Ok(rows)
    }

    /// Its server knows this place by another id from now on.
    fn is_known_by(&mut self, place: &Left, seat_id: &str) {
        for seat in &mut self.seats {
            let is_it = Left::seat(seat).as_ref() == Some(place);
            if let Some(let_in) = seat.let_in.as_mut().filter(|_| is_it) {
                seat_id.clone_into(&mut let_in.seat_id);
            }
        }
        for wish in &mut self.asked {
            if Left::asked(wish) == *place {
                seat_id.clone_into(&mut wish.seat_id);
            }
        }
    }
}

/// An agent that went to another computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Went {
    agent_id: String,
    /// What that computer is known by at each organization that both belong to.
    to: BTreeMap<String, String>,
    /// What it has at that computer already, where that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    there: Option<Along>,
    #[serde(default)]
    along: Along,
    /// The places among these that their server may still have as this computer's, by their ids.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    waits: BTreeSet<String>,
    /// What it had here was taken from it. Before that it is only about to go.
    #[serde(default)]
    is_gone: bool,
}

/// An agent that came from another computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Came {
    agent_id: String,
    along: Along,
    /// It lives here. Before that its old computer may answer for it, and nothing but what a server
    /// says of a place makes that its own here.
    #[serde(default)]
    lives_here: bool,
    /// It had all of this here before it went: what it shares is as its links say, and where a
    /// server hands no place over, that is its still.
    #[serde(default)]
    is_back: bool,
}

impl Went {
    fn of(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            to: BTreeMap::new(),
            there: None,
            along: Along::default(),
            waits: BTreeSet::new(),
            is_gone: false,
        }
    }

    /// Whether the other computer may still hand this place over to this one: as it said, its
    /// server had not heard of that yet.
    fn may_still_come(&self, seat_id: &str) -> bool {
        let late = self.there.as_ref().and_then(|there| there.late.as_ref());
        late.is_some_and(|late| late.contains(seat_id))
    }
}

impl Came {
    fn new(agent_id: &str, along: Along) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            along,
            lives_here: false,
            is_back: false,
        }
    }

    /// Written down for as long as something is still to come, and that it lives here for good: a
    /// move that is made once more brings nothing back that its owner has changed here since.
    fn is_kept(
        &self,
        rows: &mut Vec<Row>,
        gone: &mut Vec<(&'static str, String)>,
    ) -> Result<(), Unavailable> {
        match self.along.is_empty() && !self.lives_here {
            true => gone.push((CAME, self.agent_id.clone())),
            false => rows.push(row(CAME, self.agent_id.clone(), self)?),
        }
        Ok(())
    }
}

// ---- as they are kept ----------------------------------------------------------------------------

async fn all<T: DeserializeOwned>(app: &App, kind: &'static str) -> Result<Vec<T>, Unavailable> {
    let kept = app.fleet.kept_listed(kind).await?.into_iter();
    Ok(kept
        .filter_map(|(_, bytes)| serde_json::from_slice(&bytes).ok())
        .collect())
}

async fn one<T: DeserializeOwned>(
    app: &App,
    kind: &'static str,
    agent_id: &str,
) -> Result<Option<T>, Unavailable> {
    let kept = app.fleet.kept_book(kind, agent_id.to_owned()).await?;
    Ok(kept.and_then(|kept| serde_json::from_slice(&kept).ok()))
}

/// The places in a room that come along with agents, each with the agent's id, and those that went
/// and may be this computer's still: these are nobody's here.
pub(super) async fn places_in(
    app: &App,
    (org_id, room_id): (&str, &str),
) -> Result<Vec<(String, Option<String>)>, Unavailable> {
    let mut known = Vec::new();
    for went in all::<Went>(app, WENT).await? {
        let there = went.along.places().filter(|it| it.is_in(org_id, room_id));
        let waits = there.filter(|place| went.waits.contains(&place.seat_id));
        known.extend(waits.map(|place| (place.seat_id, None)));
    }
    for came in all::<Came>(app, CAME).await? {
        let there = came.along.places().filter(|it| it.is_in(org_id, room_id));
        known.extend(there.map(|place| (place.seat_id, Some(came.agent_id.clone()))));
    }
    Ok(known)
}

/// What this computer is known by at each of its organizations, or at those that this agent works
/// for, whose it is there, and what the organization is called. One that cannot be asked for that
/// now is left out.
pub(crate) async fn known_at(app: &App, agent: Option<&Member>) -> Value {
    let works_there = |org: &Arc<Membership>| {
        let of = agent.map(|agent| agent.record.org_id.as_deref());
        of.is_none_or(|of| app.org.works_for(of, &org.org_id()))
    };
    let mut at = Map::new();
    for org in app.org.all().into_iter().filter(works_there) {
        let (orgs, of) = (app.org.clone(), org.clone());
        let known = beside(move || places::known_as(&orgs, &of)).await;
        if let Some(host_id) = known.ok().flatten() {
            let joined = org.joined();
            let whose = json!({
                "name": joined.org_name, "user_id": joined.user_id, "host_id": host_id,
            });
            at.insert(joined.org_id, whose);
        }
    }
    Value::Object(at)
}

/// What an agent has in its organizations, for the computer that it moves to or comes from
/// (`along`). Of one that went from here, that is what it took with it, and what stayed is told
/// beside it (`stays`).
pub(crate) async fn along(app: &App, agent_id: &str) -> Result<Value, Unavailable> {
    let mut has = has(app, agent_id).await?;
    has.links = artifacts::links_of(app, agent_id).await?;
    if let Some(came) = one::<Came>(app, CAME, agent_id).await? {
        has = has.filled_up(came.along);
    }
    let Some(went) = one::<Went>(app, WENT, agent_id).await? else {
        return Ok(json!({ "along": has.told(app) }));
    };
    if !went.is_gone {
        return Ok(json!({ "along": has.filled_up(went.along).told(app) }));
    }
    let along = Along {
        late: Some(went.waits),
        ..went.along.told(app)
    };
    Ok(json!({ "along": along, "stays": has.told(app) }))
}

/// What it has here now, but for where it shares what it made.
async fn has(app: &App, agent_id: &str) -> Result<Along, Unavailable> {
    let mut has = Along {
        seats: seats(app).await?,
        asked: sit::wishes(app).await?,
        follows: follow::all(app).await?,
        limits: limit::all(app).await?,
        paces: follow::limits(app).await?,
        ..Along::default()
    };
    has.only_of(agent_id);
    Ok(has)
}

// ---- when something ends -------------------------------------------------------------------------

/// This computer left the organization: nothing goes or comes there any more.
pub(super) async fn forget(app: &App, org_id: &str) -> Result<(), Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    for mut went in all::<Went>(app, WENT).await? {
        went.to.remove(org_id);
        let both = [Some(&mut went.along), went.there.as_mut()].into_iter();
        for along in both.flatten() {
            along.only_in(|of| of != org_id);
        }
        let left: BTreeSet<String> = went.along.places().map(|it| it.seat_id).collect();
        went.waits.retain(|seat_id| left.contains(seat_id));
        rows.push(row(WENT, went.agent_id.clone(), &went)?);
    }
    for mut came in all::<Came>(app, CAME).await? {
        came.along.only_in(|of| of != org_id);
        came.is_kept(&mut rows, &mut gone)?;
    }
    app.fleet.change_together(rows, gone).await
}

/// An agent is no more here, or works for somebody else: what was still to come for it in these
/// organizations is given back. What it was to hand over to another computer is handed over all the
/// same. Answers in which organizations something is.
pub(super) async fn leaves(
    app: &App,
    agent_id: &str,
    of: impl Fn(&str) -> bool,
) -> Result<BTreeSet<String>, Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let is_here = app.fleet.directory().member_by_id(agent_id).is_some();
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    let mut orgs = BTreeSet::new();
    if let Some(mut came) = one::<Came>(app, CAME, agent_id).await? {
        for place in came.along.places().filter(|place| of(&place.org_id)) {
            rows.push(place.row()?);
            orgs.insert(place.org_id);
        }
        came.along.only_in(|org_id| !of(org_id));
        came.lives_here &= is_here;
        came.is_kept(&mut rows, &mut gone)?;
    }
    let went = one::<Went>(app, WENT, agent_id).await?;
    if !is_here && went.is_some_and(|went| went.waits.is_empty()) {
        gone.push((WENT, agent_id.to_owned()));
    }
    app.fleet.change_together(rows, gone).await?;
    Ok(orgs)
}
