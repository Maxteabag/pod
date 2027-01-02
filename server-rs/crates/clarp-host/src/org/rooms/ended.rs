//! Requests to come into a chat that ended without a yes.
//!
//! The owner of an agent says no in an app of theirs, or takes the request away there, or nobody
//! can answer it any more. The agent hears that once. What became of its request is kept after
//! that: it stands where the agent looks for the request, and is said where it asks for the same
//! again.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::chats::Whom;
use super::seat_key;
use super::sit::{self, Wish};
use super::two::{self, History};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::kept::{Key, Kind, fits};
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;
use crate::org::{ask, says};

/// The kind they are kept under: the last one of each agent for each chat.
const ENDED: &str = "org-room-refused";
pub(super) const KEPT: Kind = Kind::book(ENDED, Key::Plain, fits::<Ended>).when_read();

/// How a request ended that was not answered with a yes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum End {
    /// The owner of the agent said no.
    Refused,
    /// It was taken away without an answer: by them in an app of theirs, or because the other one of
    /// the two has left. Which of the two it was its server does not say.
    Gone,
}

impl End {
    /// What a place says that was asked for. `None`: it is still to be answered, or it was let in.
    fn of(place: &Value) -> Option<Self> {
        match place["state"].as_str() {
            Some("declined") => Some(Self::Refused),
            Some("removed") => Some(Self::Gone),
            _ => None,
        }
    }

    /// What is said of it beside the request.
    pub(super) fn note(self) -> &'static str {
        match self {
            Self::Refused => "Its owner said no. They are asked again only once they say so.",
            Self::Gone => {
                "It was taken away without an answer: by its owner, or because the other person is no \
                 longer in the organization. They are asked again only once they say so."
            }
        }
    }
}

/// A request that ended, as it was asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Ended {
    pub org_id: String,
    room_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    with: Option<String>,
    #[serde(default = "History::unsaid")]
    history: History,
    asked_at_ms: i64,
    /// When this computer heard of it.
    ended_at_ms: i64,
    pub how: End,
}

impl Ended {
    fn key(&self) -> String {
        seat_key(&self.org_id, &self.room_id, &self.agent_id)
    }
}

/// The record of one, for when the agent sits there after all or asks anew.
pub(super) fn gone(key: &str) -> (&'static str, String) {
    (ENDED, key.to_owned())
}

// ---- hearing of it -------------------------------------------------------------------------------

/// Looks how the request of an agent stands that was not let in, and tells it where that is over.
/// Not every server says it: with one that does not the request waits for a yes.
pub(super) async fn look(app: &App, org: &Arc<Membership>, wish: &Wish) -> Result<(), OrgRefusal> {
    let Some(how) = stands(org, wish).await? else {
        return Ok(());
    };
    // It may have been taken back here meanwhile, or asked for anew.
    if !is_it(app, wish).await? {
        return Ok(());
    }
    // Told first: what is told under this id a second time is not said again, and what is written
    // down as ended and was not told would never be. One that cannot be told now, as an agent whose
    // record cannot be opened, holds up nobody: its request stays as it is for the next look.
    let person = called(org, wish).await;
    if !ask::was_not_let_in(app, wish, how, person.as_deref()).await {
        return Ok(());
    }
    let ended = Ended {
        org_id: wish.org_id.clone(),
        room_id: wish.room_id.clone(),
        agent_id: wish.agent_id.clone(),
        with: wish.with.clone(),
        history: wish.history,
        asked_at_ms: wish.asked_at_ms,
        ended_at_ms: app.clock.now_ms(),
        how,
    };
    let bytes = serde_json::to_vec(&ended).map_err(|why| Unavailable::new(why.to_string()))?;
    let _one = app.org.rooms().changing.lock().await;
    if is_it(app, wish).await? {
        let rows = vec![(ENDED, ended.key(), bytes)];
        app.fleet.change_together(rows, vec![wish.gone()]).await?;
    }
    Ok(())
}

/// An agent was put away while it waited, and asks no more. Its owner reads that in its chat. The
/// agent is told nothing, which would have it work again.
pub(super) async fn put_away(app: &App, wish: &Wish) {
    let person = match app.org.reach(&wish.org_id) {
        Some(org) => called(&org, wish).await,
        None => None,
    };
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(&wish.agent_id) else {
        return;
    };
    let line = says::not_let_in(&wish.name, person.as_deref(), End::Gone);
    let id = format!("put-away:{}", wish.seat_id);
    if let Err(why) = agent.agent.note_line(id, line).await {
        eprintln!("clarp-host: {}: {}", agent.record.session, why.0);
    }
}

async fn is_it(app: &App, wish: &Wish) -> Result<bool, Unavailable> {
    let now = sit::wish_for(app, &wish.key()).await?;
    Ok(now.is_some_and(|now| now.seat_id == wish.seat_id))
}

/// How a request ended, by what its server says of the place that was asked for.
async fn stands(org: &Arc<Membership>, wish: &Wish) -> Result<Option<End>, OrgRefusal> {
    let path = format!("/v1/rooms/{}/agents/{}", wish.room_id, wish.seat_id);
    let of = org.clone();
    let place = beside(move || {
        if !of.card()?.seat_requests {
            return Ok(None);
        }
        match of.server().get(&path) {
            Ok(place) => Ok(End::of(&place)),
            // The chat itself may be gone.
            Err(why) if matches!(why.code.as_str(), "seat_not_found" | "room_not_found") => {
                Ok(Some(End::Gone))
            }
            Err(why) => Err(why),
        }
    });
    place.await
}

/// What the other one of the two is called, where the agent asked for the chat by who that is, or
/// sat in it on another computer.
async fn called(org: &Arc<Membership>, wish: &Wish) -> Option<String> {
    if let Some(sat) = &wish.sat {
        return two::other_in(&sat.seat.room_name, &org.joined());
    }
    let (server, with) = (org.server(), wish.with.clone()?);
    let person = beside(move || server.member(&with)).await.ok()?;
    Some(person["display_name"].as_str()?.to_owned())
}

// ---- what is told of it --------------------------------------------------------------------------

async fn all(app: &App, org_id: &str) -> Result<Vec<Ended>, Unavailable> {
    let kept = app.fleet.kept_listed(ENDED).await?.into_iter();
    let ended = kept.filter_map(|(_, bytes)| serde_json::from_slice::<Ended>(&bytes).ok());
    Ok(ended.filter(|ended| ended.org_id == org_id).collect())
}

/// The requests of this agent that ended, or those of every agent here.
pub(super) async fn told_to(
    app: &App,
    org_id: &str,
    agent_id: Option<&str>,
) -> Result<Vec<Value>, Unavailable> {
    let mut ended = all(app, org_id).await?;
    ended.retain(|ended| agent_id.is_none_or(|agent_id| ended.agent_id == agent_id));
    let directory = app.fleet.directory();
    let row = |ended: &Ended| {
        let agent = directory.member_by_id(&ended.agent_id)?;
        Some(json!({
            "room_id": ended.room_id,
            "with": ended.with,
            "session": agent.record.session,
            "history": ended.history,
            "asked_at_ms": ended.asked_at_ms,
            "ended_at_ms": ended.ended_at_ms,
            "how": ended.how,
            "note": ended.how.note(),
        }))
    };
    Ok(ended.iter().filter_map(row).collect())
}

/// How the last request of an agent ended to come into this chat. `None`: it made none that did,
/// or it asked anew.
pub(super) async fn of(
    app: &App,
    org_id: &str,
    whom: &Whom,
    agent_id: &str,
) -> Result<Option<End>, Unavailable> {
    let ended = all(app, org_id).await?.into_iter();
    let mut its_own = ended.filter(|ended| ended.agent_id == agent_id);
    let found = its_own.find(|ended| whom.is(&ended.room_id, ended.with.as_deref()));
    Ok(found.map(|ended| ended.how))
}

/// Forgets these.
pub(super) async fn forget(app: &App, which: impl Fn(&Ended) -> bool) -> Result<(), Unavailable> {
    let kept = app.fleet.kept_listed(ENDED).await?.into_iter();
    let ended = kept.filter_map(|(_, bytes)| serde_json::from_slice::<Ended>(&bytes).ok());
    let those = ended.filter(|ended| which(ended));
    let those = those.map(|ended| gone(&ended.key())).collect();
    app.fleet.change_together(Vec::new(), those).await
}
