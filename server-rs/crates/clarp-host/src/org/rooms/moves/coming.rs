//! An agent that came from another computer: what comes along is written down, and becomes its own
//! here once the other computer has let go of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use clarp_org::{OrgLink, Seat as Place, Wake, verify_message};
use serde_json::{Value, json};

use super::{Along, CAME, Came, WENT, Went, all, one, row};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::follow::{self, Subscription};
use crate::org::members::Membership;
use crate::org::rooms::limit::{self, Limit};
use crate::org::rooms::places::{self, Left};
use crate::org::rooms::sit::{self, Sat, Terms, Wish};
use crate::org::rooms::two::{History, LetIn};
use crate::org::rooms::{
    SEATS, Seat, belongs_there, ended, files, held_seat, history, stream, valid_room_id,
};
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;
use crate::org::{artifacts, listener};

/// An agent was made here from what another computer has of it. Until it [lives here](lives_here),
/// that one may answer for it.
pub(crate) async fn is_copied(app: &App, agent_id: &str, along: Along) -> Result<(), Unavailable> {
    let along = along.read(app, agent_id);
    let _one = app.org.rooms().changing.lock().await;
    is_to_come(app, Came::new(agent_id, along)).await
}

/// What comes along with an agent, as its other computer says now that it has let go of it. Where
/// its server hands over a place, that is the agent's here at once; all else is once it
/// [lives here](lives_here).
///
/// One that was here before has what it shared from here as that was. `along` is `None` where its
/// other computer cannot say any more what it had: then it comes with what it went with, and has
/// its places again whenever their server gives them back.
pub(crate) async fn comes(
    app: &App,
    agent_id: &str,
    along: Option<Along>,
) -> Result<(), Unavailable> {
    let along = along.map(|along| along.read(app, agent_id));
    let _one = app.org.rooms().changing.lock().await;
    let before = one::<Came>(app, CAME, agent_id).await?;
    if let Some(went) = one::<Went>(app, WENT, agent_id).await? {
        let mut along = along.unwrap_or_else(|| went.along.clone());
        along.links = as_known_here(&went.along.links, &along.links, true);
        // And what was to come from somewhere else still is.
        let before = before.map(|before| before.along).unwrap_or_default();
        let came = Came {
            is_back: true,
            ..Came::new(agent_id, along.filled_up(before))
        };
        return is_to_come(app, came).await;
    }
    let (Some(mut along), before) = (along, before) else {
        return Ok(());
    };
    let mut came = before.unwrap_or_else(|| Came::new(agent_id, Along::default()));
    if came.lives_here {
        // What it has here otherwise is its owner's to change by now.
        let late = along.late.clone();
        let follows = std::mem::take(&mut along.follows);
        along = along.only_places();
        let is_there = |of: &Subscription| along.seats.iter().any(|seat| of.is_of(seat));
        along.follows = follows.into_iter().filter(is_there).collect();
        came.along = came.along.filled_up(along);
        came.along.late = late;
    } else {
        along.links = as_known_here(&came.along.links, &along.links, false);
        came.along = along;
    }
    is_to_come(app, came).await
}

/// Where artifacts are shared, as what this computer has of them goes by it: that may be another
/// revision than the other one had last. What their owner wants of each is as they said there.
/// `all`: also those that the other one does not share.
fn as_known_here(
    here: &BTreeMap<String, OrgLink>,
    there: &BTreeMap<String, OrgLink>,
    all: bool,
) -> BTreeMap<String, OrgLink> {
    let mut links = match all {
        true => here.clone(),
        false => BTreeMap::new(),
    };
    for (artifact_id, link) in there {
        let known = match here.get(artifact_id) {
            Some(known) => OrgLink {
                auto_push: link.auto_push,
                ..known.clone()
            },
            None => link.clone(),
        };
        links.insert(artifact_id.clone(), known);
    }
    links
}

/// Written down, and with that it is away from here no more.
async fn is_to_come(app: &App, came: Came) -> Result<(), Unavailable> {
    let (mut rows, mut gone) = (Vec::new(), vec![(WENT, came.agent_id.clone())]);
    came.is_kept(&mut rows, &mut gone)?;
    app.fleet.change_together(rows, gone).await
}

/// An agent lives here from now on, and whatever came along with it is its own.
pub(crate) async fn lives_here(app: &App, agent_id: &str) -> Result<(), Unavailable> {
    let orgs = {
        let _one = app.org.rooms().changing.lock().await;
        let Some(mut came) = one::<Came>(app, CAME, agent_id).await? else {
            return Ok(());
        };
        if !std::mem::replace(&mut came.lives_here, true) {
            let (kind, key, bytes) = row(CAME, agent_id.to_owned(), &came)?;
            app.fleet.keep(kind, key, Some(bytes)).await?;
        }
        came.along.orgs()
    };
    for org in orgs.iter().filter_map(|org_id| app.org.reach(org_id)) {
        sit::let_in_meanwhile(app, &org, None);
    }
    Ok(())
}

/// Has agents that came from another computer sit where they sat there, and wait where they
/// waited, as soon as their places are this computer's.
pub(in crate::org::rooms) async fn take_in(
    app: &App,
    org: &Arc<Membership>,
    room_id: Option<&str>,
) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    for came in all::<Came>(app, CAME).await? {
        // One that was put away sits where it sat all the same.
        let agent = belongs_there(app, &came.agent_id, &org_id);
        let Some(agent) = agent.filter(|agent| agent.agent.require_here().is_ok()) else {
            continue;
        };
        let mut along = came.along.clone();
        along.only_in(|of| of == org_id);
        let mut follows_more = false;
        let is_meant = |of: &str| room_id.is_none_or(|room_id| room_id == of);
        for seat in along.seats.iter().filter(|seat| is_meant(&seat.room_id)) {
            let follows = along.follows.iter().find(|of| of.is_of(seat));
            let limit = along.limits.iter().find(|limit| limit.is_of(seat));
            let let_in = match Left::seat(seat) {
                Some(place) => match has_come(app, org, (&came, &place)).await? {
                    Some(said) if said["state"].as_str().is_some_and(|it| it != "active") => {
                        let sat = Sat {
                            seat: seat.clone(),
                            follows: follows.cloned(),
                            limit: limit.cloned(),
                        };
                        waits(app, asked_for(sat, &place, &said, app.clock.now_ms())).await?;
                        continue;
                    }
                    Some(said) => LetIn::read(&said).or_else(|| seat.let_in.clone()),
                    None => {
                        is_nobodys(app, &came, &place).await?;
                        continue;
                    }
                },
                None if came.lives_here => None,
                None => continue,
            };
            let seat = Seat {
                let_in,
                ..seat.clone()
            };
            match sits(app, org, &agent, seat, (follows, limit)).await {
                Err(why) if why.passing() => return Err(why),
                Err(why) => eprintln!(
                    "clarp-host: an agent that came here does not sit in a room of {org_id}: {why}"
                ),
                Ok(()) => follows_more |= follows.is_some(),
            }
        }
        for wish in along.asked.iter().filter(|wish| is_meant(&wish.room_id)) {
            let place = Left::asked(wish);
            match has_come(app, org, (&came, &place)).await? {
                Some(said) => {
                    let wish = Wish {
                        seat_id: is_known_by(&said, &place),
                        ..wish.clone()
                    };
                    waits(app, wish).await?;
                }
                None => is_nobodys(app, &came, &place).await?,
            }
        }
        if came.lives_here && room_id.is_none() {
            follows_more |= goes_on(app, &agent, &org_id).await?;
        }
        if follows_more {
            // What changed on the way is looked at.
            listener::lists_soon(app, org);
        }
    }
    Ok(())
}

/// What its server says of a place that comes along, where it is this computer's by now: with that
/// its move is over there. `None`: another computer has it still, or nobody does.
async fn has_come(
    app: &App,
    org: &Arc<Membership>,
    (came, place): (&Came, &Left),
) -> Result<Option<Value>, OrgRefusal> {
    let (orgs, of, is_back) = (app.org.clone(), org.clone(), came.is_back);
    let path = format!("{}/move", place.path());
    let said = beside(move || {
        // A server that hands over no places has left this one where it was.
        if !of.card()?.seat_moves {
            return Ok(is_back.then_some(Value::Null));
        }
        let own = places::known_as(&orgs, &of)?;
        let to = json!({ "host_id": own });
        of.server().post(&path, &to).map(Some)
    });
    match said.await {
        Ok(said) => Ok(said),
        Err(why) if why.passing() => Err(why),
        Err(why) => {
            if why.code != "seat_not_found" {
                let id = &place.room_id;
                eprintln!("clarp-host: a place in the chat {id} does not come along: {why}");
            }
            Ok(None)
        }
    }
}

/// What its server knows a place by now: another one is asked for where the computer that it goes
/// to is its organization's.
fn is_known_by(said: &Value, place: &Left) -> String {
    let now = said["seat_id"].as_str().filter(|id| valid_room_id(id));
    now.unwrap_or(&place.seat_id).to_owned()
}

/// What an agent waits for here that sat in a chat on another computer, and whose owner is asked
/// whether it may on this one. It asked for nothing itself.
fn asked_for(sat: Sat, place: &Left, said: &Value, now_ms: i64) -> Wish {
    let seat = &sat.seat;
    let name = seat.let_in.as_ref().map(|let_in| let_in.name.clone());
    Wish {
        org_id: seat.org_id.clone(),
        room_id: seat.room_id.clone(),
        agent_id: seat.agent_id.clone(),
        seat_id: is_known_by(said, place),
        name: name.unwrap_or_default(),
        with: None,
        terms: Terms::default(),
        history: seat.history().unwrap_or_else(History::unsaid),
        asked_at_ms: now_ms,
        sat: Some(Box::new(sat)),
    }
}

/// Its server does not have this place as this computer's. Where the other one has let go of it and
/// has told the server so, it ended, and is not to come any more.
async fn is_nobodys(app: &App, came: &Came, place: &Left) -> Result<(), Unavailable> {
    let late = came.along.late.as_ref();
    if late.is_none_or(|late| late.contains(&place.seat_id)) {
        return Ok(());
    }
    let _one = app.org.rooms().changing.lock().await;
    let Some(mut came) = one::<Came>(app, CAME, &came.agent_id).await? else {
        return Ok(());
    };
    came.along.without(place)?;
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    came.is_kept(&mut rows, &mut gone)?;
    app.fleet.change_together(rows, gone).await
}

/// Has an agent sit here with what it remembers of a room from another computer. What was said there
/// since is taken in first, all at once: some of it may have its answer already.
async fn sits(
    app: &App,
    org: &Arc<Membership>,
    agent: &Arc<Member>,
    mut seat: Seat,
    (follows, limit): (Option<&Subscription>, Option<&Limit>),
) -> Result<(), OrgRefusal> {
    let joined = org.joined();
    let asked = seat.memory.asked.first();
    let asked = asked.map_or(u64::MAX, |question| question.seq.saturating_sub(1));
    let after = asked.min(seat.memory.after_seq);
    let (server, id) = (org.server(), seat.room_id.clone());
    let folder = files::folder(&app.org, &seat.org_id, &seat.room_id);
    let raw = beside(move || {
        if let Some(folder) = folder {
            let made = files::make(&folder);
            made.map_err(|why| OrgRefusal::new(503, "not_kept", why.to_string()))?;
        }
        history::since(&server, &id, after, usize::MAX)
    });
    let (before, org_key) = (seat.reads_after(), &joined.org_public_key);
    let mut said = Vec::new();
    for message in &raw.await? {
        said.extend(verify_message(message, &seat.room_id, before, org_key));
    }
    let mut memory = seat.memory.clone();
    let handles = seat.mentioned_by(&agent.record);
    let place = Place {
        user_id: &joined.user_id,
        agent: seat.name_of(&agent.record),
        handles: &handles,
        // Who follows the room hears all of it.
        wake: if follows.is_some() {
            Wake::Every
        } else {
            seat.wake
        },
        max_hops: seat.max_hops,
    };
    memory.catches_up(&said, &place);
    seat.memory = memory;
    {
        let _one = app.org.rooms().changing.lock().await;
        let Some(mut came) = one::<Came>(app, CAME, &seat.agent_id).await? else {
            return Ok(());
        };
        let key = seat.key();
        // Another look had it sit here meanwhile, and what was changed about that since stands.
        if came.along.seats.iter().all(|it| it.key() != key) {
            return Ok(());
        }
        came.along.seats.retain(|it| it.key() != key);
        came.along.follows.retain(|of| !of.is_of(&seat));
        let (mut rows, mut gone) = (Vec::new(), vec![ended::gone(&key)]);
        // Somebody here may have had it sit down there otherwise by now.
        if held_seat(app, &key).await?.is_none() {
            rows.push(row(SEATS, key, &seat)?);
        }
        if let Some(of) = follows {
            rows.push(row(follow::KIND, of.id.clone(), of)?);
        }
        // What their owner set for this room on this computer stands.
        if let Some(limit) = limit
            && limit::limit_for(app, &seat).await?.is_none()
        {
            rows.push(limit.row()?);
        }
        came.along.only_their_limits();
        came.is_kept(&mut rows, &mut gone)?;
        app.fleet.change_together(rows, gone).await?;
    }
    stream::follow(app, &seat.org_id, &seat.room_id);
    Ok(())
}

/// An agent waits here for what it asked for on another computer, or for a yes to sit here where it
/// sat there. What became of that is looked at with everything that agents wait for.
async fn waits(app: &App, mut wish: Wish) -> Result<(), Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let Some(mut came) = one::<Came>(app, CAME, &wish.agent_id).await? else {
        return Ok(());
    };
    let key = wish.key();
    // Another look had it wait here meanwhile, as in `sits`.
    let mut to_come = came.along.seats.iter().map(Seat::key);
    if !to_come.any(|it| it == key) && came.along.asked.iter().all(|it| it.key() != key) {
        return Ok(());
    }
    came.along.asked.retain(|it| it.key() != key);
    if let Some(sat) = &wish.sat {
        came.along.seats.retain(|it| it.key() != key);
        came.along.follows.retain(|of| !of.is_of(&sat.seat));
        came.along.only_their_limits();
    }
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    // It may sit there or have asked for that here by now, by this place or by one of its own here.
    let sits = held_seat(app, &key).await?;
    let asked = sit::wish_for(app, &key).await?;
    let sits_by = sits
        .as_ref()
        .map(|seat| Left::seat(seat).map(|place| place.seat_id));
    let asks_by = asked.as_ref().map(|here| Some(here.seat_id.clone()));
    if let Some(by) = sits_by.or(asks_by)
        && by.as_ref() != Some(&wish.seat_id)
    {
        rows.push(Left::asked(&wish).row()?);
    }
    match (sits, asked) {
        (Some(_), _) => {}
        (None, Some(mut here)) => {
            here.sat = here.sat.take().or_else(|| wish.sat.take());
            rows.push(here.row()?);
        }
        (None, None) => rows.push(wish.row()?),
    }
    came.is_kept(&mut rows, &mut gone)?;
    app.fleet.change_together(rows, gone).await
}

/// What an agent that lives here now follows outside of the rooms it is still to sit in, and what
/// it shares, goes on here. Answers whether it follows more now.
///
/// It goes by what is still to come: what another look had go on here is its owner's to change.
async fn goes_on(app: &App, agent: &Arc<Member>, org_id: &str) -> Result<bool, OrgRefusal> {
    let Some(came) = one::<Came>(app, CAME, &agent.record.agent_id).await? else {
        return Ok(false);
    };
    let mut along = came.along;
    along.only_in(|of| of == org_id);
    let Along {
        seats,
        mut follows,
        links,
        mut paces,
        ..
    } = along;
    follows.retain(|of| !seats.iter().any(|seat| of.is_of(seat)));
    if follows.is_empty() && links.is_empty() && paces.is_empty() {
        return Ok(false);
    }
    artifacts::come_along(app, agent, &links).await?;
    let _one = app.org.rooms().changing.lock().await;
    let came = one::<Came>(app, CAME, &agent.record.agent_id).await?;
    let Some(mut came) = came else {
        return Ok(false);
    };
    follows.retain(|of| came.along.follows.iter().any(|it| it.id == of.id));
    paces.retain(|pace| came.along.paces.contains(pace));
    let is_new = |of: &Subscription| follows.iter().all(|it| it.id != of.id);
    came.along.follows.retain(is_new);
    came.along.links.retain(|id, _| !links.contains_key(id));
    came.along.paces.retain(|pace| !paces.contains(pace));
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    for of in &follows {
        rows.push(row(follow::KIND, of.id.clone(), of)?);
    }
    // What their owner set for it on this computer stands.
    let (paces, _set) = follow::not_set_yet(app, &paces).await?;
    for pace in &paces {
        rows.push(pace.row()?);
    }
    came.is_kept(&mut rows, &mut gone)?;
    app.fleet.change_together(rows, gone).await?;
    Ok(!follows.is_empty())
}
