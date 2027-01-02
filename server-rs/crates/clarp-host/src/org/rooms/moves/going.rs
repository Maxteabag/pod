//! An agent that goes to another computer: what it has here is taken from it, and its places are
//! handed over.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use clarp_org::OrgLink;
use serde_json::{Value, json};

use super::{Along, CAME, Came, WENT, Went, all, has, one, row};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::rooms::places::Left;
use crate::org::rooms::sit::{self, Wish};
use crate::org::rooms::{SEATS, no_longer_sit, valid_room_id, working};
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;
use crate::org::{artifacts, follow};

/// An agent is about to be marked as moved to another computer, which is known by these at its
/// organizations. That is written down first: what it has there goes along also where this computer
/// stops right after the mark. `there`: what it has at that computer already, as that one told.
pub(crate) async fn goes_to(
    app: &App,
    agent_id: &str,
    to: BTreeMap<String, String>,
    there: Option<Along>,
) -> Result<(), Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let before = one::<Went>(app, WENT, agent_id).await?;
    let went = Went {
        to,
        there: there.map(|there| there.read(app, agent_id)),
        is_gone: false,
        ..before.unwrap_or_else(|| Went::of(agent_id))
    };
    keep(app, &went).await
}

async fn keep(app: &App, went: &Went) -> Result<(), Unavailable> {
    let (kind, key, bytes) = row(WENT, went.agent_id.clone(), went)?;
    app.fleet.keep(kind, key, Some(bytes)).await
}

/// What whoever moves an agent is told of its places, beside what goes along.
#[derive(Default)]
struct Told {
    /// Those where its owner is asked whether it may sit there on the other computer too.
    asks: Vec<Value>,
    /// Those that stay here, and why.
    stays: Vec<Value>,
}

/// It is moved. What it has in those organizations is taken from it, and its places are handed over.
/// Answers all of it for its other computer, and for whoever moves it where its owner is asked,
/// where it stays quiet, and where its server could not be reached yet.
pub(crate) async fn goes(app: &App, agent_id: &str) -> Result<Value, OrgRefusal> {
    take_out(app, agent_id).await?;
    let mut told = Told::default();
    let to = one::<Went>(app, WENT, agent_id).await?.map(|went| went.to);
    for org_id in to.unwrap_or_default().keys() {
        let Some(org) = app.org.reach(org_id) else {
            continue;
        };
        let is_its = |went: &Went, _: &Left| went.agent_id == agent_id;
        if hand_over(app, &org, is_its, &mut told).await.is_err() {
            // That goes on by itself, as soon as it can.
            sit::let_in_meanwhile(app, &org, None);
        }
    }
    let went = one::<Went>(app, WENT, agent_id).await?;
    let went = went.unwrap_or_else(|| Went::of(agent_id));
    let waits = went.waits.iter().filter(|id| !went.may_still_come(id));
    let waits: Vec<Value> = waits.filter_map(|id| went.along.called(id)).collect();
    let along = Along {
        late: Some(went.waits),
        ..went.along.told(app)
    };
    let Told { asks, stays } = told;
    Ok(json!({ "along": along, "waits": waits, "asks": asks, "stays": stays }))
}

/// Takes what an agent has from it, and writes down where that goes. What it was answering is over
/// here, and what it was asked goes along.
async fn take_out(app: &App, agent_id: &str) -> Result<(), OrgRefusal> {
    links_go(app, agent_id).await?;
    let taken = {
        let _one = app.org.rooms().changing.lock().await;
        let _follows = follow::at_rest(app, agent_id).await?;
        let Some(went) = one::<Went>(app, WENT, agent_id).await? else {
            return Ok(());
        };
        let goes = |org_id: &str| went.to.contains_key(org_id);
        let mut taken = has(app, agent_id).await?;
        taken.only_in(goes);
        let mut gone: Vec<_> = taken.seats.iter().map(|it| (SEATS, it.key())).collect();
        gone.extend(taken.asked.iter().map(Wish::gone));
        gone.extend(taken.follows.iter().map(|of| (follow::KIND, of.id.clone())));
        gone.extend(taken.paces.iter().map(follow::Limit::gone));
        let mut rows = Vec::new();
        let mut along = taken.clone();
        // What was still to come here goes on from here.
        if let Some(mut came) = one::<Came>(app, CAME, agent_id).await? {
            let mut comes = came.along.clone();
            comes.only_in(goes);
            along = along.filled_up(comes);
            came.along.only_in(|org_id| !goes(org_id));
            (came.lives_here, came.is_back) = (false, false);
            came.is_kept(&mut rows, &mut gone)?;
        }
        let before: BTreeSet<String> = went.along.places().map(|it| it.seat_id).collect();
        along = along.filled_up(went.along.clone());
        // A place that the other computer has handed over may not be known here yet. Whether the
        // agent still has anything else is known here.
        if let Some(there) = went.there.clone() {
            along = along.filled_up(there.only_places());
        }
        let new = along.places().filter(|place| goes(&place.org_id));
        let new = new.map(|place| place.seat_id);
        let new = new.filter(|seat_id| !before.contains(seat_id));
        let went = Went {
            waits: went.waits.iter().cloned().chain(new).collect(),
            along,
            is_gone: true,
            ..went
        };
        rows.push(row(WENT, agent_id.to_owned(), &went)?);
        app.fleet.change_together(rows, gone).await?;
        taken
    };
    no_longer_sit(app, &taken.seats).await?;
    follow::ask_no_more(app, &taken.follows).await;
    // That it was at work is taken back while its places are this computer's.
    working::are_over(app, &taken.seats).await;
    Ok(())
}

/// What it shares is the other computer's to keep up to date from here on: everything that the other
/// one has as well. What only this one has is kept up to date here. Where it was shared is written
/// down before it is let go of.
async fn links_go(app: &App, agent_id: &str) -> Result<(), OrgRefusal> {
    let Some(went) = one::<Went>(app, WENT, agent_id).await? else {
        return Ok(());
    };
    let agent = app.fleet.directory().member_by_id(agent_id).cloned();
    let Some(agent) = agent else {
        return Ok(());
    };
    let is_there = |artifact_id: &String| {
        let there = went.there.as_ref();
        there.is_none_or(|there| there.links.contains_key(artifact_id))
    };
    let goes = |(artifact_id, link): &(String, OrgLink)| {
        went.to.contains_key(&link.org_id) && is_there(artifact_id)
    };
    let shared = artifacts::links_of(app, agent_id).await?.into_iter();
    let shared: BTreeMap<_, _> = shared.filter(goes).collect();
    artifacts::sends(app, &agent, shared.keys()).await;
    let shared = artifacts::links_of(app, agent_id).await?.into_iter();
    let shared: BTreeMap<_, _> = shared.filter(goes).collect();
    if shared.is_empty() {
        return Ok(());
    }
    {
        let _one = app.org.rooms().changing.lock().await;
        let Some(mut went) = one::<Went>(app, WENT, agent_id).await? else {
            return Ok(());
        };
        went.along.links.extend(shared.clone());
        keep(app, &went).await?;
    }
    artifacts::let_go(app, &agent, shared.keys()).await
}

/// Has its server hand over what went along with agents, in this room or anywhere. What cannot go
/// stays here as it was, and its agent is quiet there.
pub(in crate::org::rooms) async fn hands_over(
    app: &App,
    org: &Arc<Membership>,
    room_id: Option<&str>,
) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    for went in all::<Went>(app, WENT).await? {
        // This computer stopped after the agent was marked, and before that was done.
        let is_moved = || {
            let agent = app.fleet.directory().member_by_id(&went.agent_id).cloned();
            agent.is_some_and(|agent| agent.agent.require_here().is_err())
        };
        if !went.is_gone && went.to.contains_key(&org_id) && is_moved() {
            take_out(app, &went.agent_id).await?;
        }
    }
    let is_there = |_: &Went, place: &Left| room_id.is_none_or(|id| id == place.room_id);
    hand_over(app, org, is_there, &mut Told::default()).await
}

async fn hand_over(
    app: &App,
    org: &Arc<Membership>,
    which: impl Fn(&Went, &Left) -> bool,
    told: &mut Told,
) -> Result<(), OrgRefusal> {
    let org_id = org.org_id();
    for went in all::<Went>(app, WENT).await? {
        let Some(host_id) = went.to.get(&org_id).filter(|_| went.is_gone) else {
            continue;
        };
        let waits = went.along.places().filter(|place| {
            place.org_id == org_id && went.waits.contains(&place.seat_id) && which(&went, place)
        });
        for place in waits {
            match goes_over(org, &place, host_id).await {
                Ok(None) if went.may_still_come(&place.seat_id) => {}
                Ok(said) => {
                    // To a computer that the organization runs its owner lets it in anew: the place
                    // has ended, and what is asked for them is another one.
                    let now = said.as_ref().and_then(|said| said["seat_id"].as_str());
                    let now = now.filter(|id| *id != place.seat_id && valid_room_id(id));
                    if now.is_some() {
                        told.asks.extend(went.along.called(&place.seat_id));
                    }
                    is_over(app, &went.agent_id, &place, now).await?;
                }
                Err(why) if why.passing() => return Err(why),
                Err(why) => {
                    eprintln!(
                        "clarp-host: an agent that was moved stays quiet in the chat {}: {why}",
                        place.room_id
                    );
                    let mut stays = went.along.called(&place.seat_id).unwrap_or_default();
                    stays["why"] = json!(why.code);
                    told.stays.push(stays);
                    stays_here(app, &went.agent_id, &place).await?;
                }
            }
        }
    }
    Ok(())
}

/// One place is the other computer's from now on. Answers how it stands there, as its server says.
/// `None`: it was not this computer's.
async fn goes_over(
    org: &Arc<Membership>,
    place: &Left,
    host_id: &str,
) -> Result<Option<Value>, OrgRefusal> {
    let (of, path) = (org.clone(), format!("{}/move", place.path()));
    let to = json!({ "host_id": host_id });
    let said = beside(move || {
        if !of.card()?.seat_moves {
            let why = "Its server hands no place over to another computer.";
            return Err(OrgRefusal::new(409, "seat_moves_unknown", why));
        }
        of.server().post(&path, &to)
    });
    match said.await {
        Err(why) if matches!(why.code.as_str(), "seat_not_found" | "room_not_found") => Ok(None),
        said => said.map(Some),
    }
}

/// Its server has heard of this one, and knows it by this id `now`, where that is another.
async fn is_over(
    app: &App,
    agent_id: &str,
    place: &Left,
    now: Option<&str>,
) -> Result<(), Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let Some(mut went) = one::<Went>(app, WENT, agent_id).await? else {
        return Ok(());
    };
    went.waits.remove(&place.seat_id);
    if let Some(seat_id) = now {
        went.along.is_known_by(place, seat_id);
    }
    let is_known = app.fleet.directory().member_by_id(agent_id).is_some();
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    match is_known || !went.waits.is_empty() {
        true => rows.push(row(WENT, agent_id.to_owned(), &went)?),
        // It was deleted here since, and there is no move left to take back.
        false => gone.push((WENT, agent_id.to_owned())),
    }
    app.fleet.change_together(rows, gone).await
}

/// This one cannot go: it is the agent's here again, as it was.
async fn stays_here(app: &App, agent_id: &str, place: &Left) -> Result<(), Unavailable> {
    let _one = app.org.rooms().changing.lock().await;
    let Some(mut went) = one::<Went>(app, WENT, agent_id).await? else {
        return Ok(());
    };
    went.waits.remove(&place.seat_id);
    let stays = went.along.without(place)?;
    let mut rows = vec![row(WENT, agent_id.to_owned(), &went)?];
    rows.extend(stays);
    app.fleet.change_together(rows, Vec::new()).await
}
