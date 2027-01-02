//! How many turns the agents of this computer have in a room in an hour at most, all of them
//! together. There is a limit only where their owner wants one.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    AGAIN_LATEST, AGAIN_SOONEST, Row, Seat, known, no_such_room, row, seat_in, valid_room_id,
};
use crate::agent::Unavailable;
use crate::edge::{ApiError, App};
use crate::kept::{Key, Kind, fits};
use crate::org::audit::{self, Entry};
use crate::org::routes::{beside, fields, org_of};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// The kind the limits are kept under, one record for each room that has one.
const LIMITS: &str = "org-room-limits";
pub(super) const KEPT: Kind = Kind::book(LIMITS, Key::Plain, fits::<Limit>).when_read();

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Limit {
    org_id: String,
    room_id: String,
    /// So many turns in an hour.
    an_hour: u32,
}

impl Limit {
    pub(super) fn key(&self) -> String {
        key(&self.org_id, &self.room_id)
    }

    /// Whether it is for the room of this seat.
    pub(super) fn is_of(&self, seat: &Seat) -> bool {
        self.key() == key_of(seat)
    }

    /// The record of it.
    pub(super) fn row(&self) -> Result<Row, Unavailable> {
        row(LIMITS, self.key(), self)
    }
}

fn key(org_id: &str, room_id: &str) -> String {
    format!("{org_id}/{room_id}")
}

/// What the limit of a seat's room goes by.
pub(super) fn key_of(seat: &Seat) -> String {
    key(&seat.org_id, &seat.room_id)
}

pub(super) async fn all(app: &App) -> Result<Vec<Limit>, Unavailable> {
    let kept = app.fleet.kept_listed(LIMITS).await?.into_iter();
    let limits = kept.filter_map(|(_, bytes)| serde_json::from_slice(&bytes).ok());
    Ok(limits.collect())
}

/// The limits in an organization, by their rooms.
pub(super) async fn limits_in(
    app: &App,
    org_id: &str,
) -> Result<HashMap<String, u32>, Unavailable> {
    let limits = all(app).await?.into_iter();
    let there = limits.filter(|limit| limit.org_id == org_id);
    Ok(there.map(|limit| (limit.room_id, limit.an_hour)).collect())
}

/// What the owner allows in the room of this seat, where they set that.
pub(super) async fn limit_for(app: &App, seat: &Seat) -> Result<Option<u32>, Unavailable> {
    limit_of(app, &key_of(seat)).await
}

async fn limit_of(app: &App, key: &str) -> Result<Option<u32>, Unavailable> {
    let kept = app.fleet.kept_book(LIMITS, key.to_owned()).await?;
    let limit = kept.and_then(|kept| serde_json::from_slice::<Limit>(&kept).ok());
    Ok(limit.map(|limit| limit.an_hour))
}

/// How many turns there are in an hour in a seat's room, once this computer can read it. `None`: as
/// many as are asked for.
pub(super) async fn once_read(app: &App, seat: &Seat) -> Option<usize> {
    let mut waits = AGAIN_SOONEST;
    loop {
        match limit_of(app, &key_of(seat)).await {
            Ok(limit) => return limit.and_then(|limit| usize::try_from(limit).ok()),
            Err(why) => eprintln!(
                "clarp-host: an answer in a room waits until this computer can read how many there \
                 are to be: {}",
                why.0
            ),
        }
        tokio::time::sleep(waits).await;
        waits = (waits * 2).min(AGAIN_LATEST);
    }
}

/// The agent of this seat was asked something, and has to wait for a turn.
pub(super) async fn is_reached(app: &App, seat: &Seat) {
    let why = "there were as many answers in this hour as their owner allows here: what was asked \
               waits";
    let entry = Entry::by_hand("too_many", &seat.room_id, why).agent(&seat.agent_id);
    audit::note(app, &seat.org_id, entry).await;
}

/// This computer left the organization, and the limits in it go with that.
pub(super) async fn forget(app: &App, org_id: &str) -> Result<(), Unavailable> {
    let mut gone = all(app).await?;
    gone.retain(|limit| limit.org_id == org_id);
    let gone = gone.iter().map(|limit| (LIMITS, limit.key())).collect();
    app.fleet.change_together(Vec::new(), gone).await
}

// ---- setting one ---------------------------------------------------------------------------------

pub(super) fn routes() -> Router<App> {
    Router::new().route("/orgs/{org_id}/rooms/{room_id}/limit", post(set))
}

/// The limit somebody asks for. `None`: there is to be none.
fn asked_for(asked: &Map<String, Value>) -> Result<Option<u32>, OrgRefusal> {
    let an_hour = match asked.get("an_hour") {
        Some(Value::Null) => return Ok(None),
        Some(number) => number
            .as_u64()
            .and_then(|number| u32::try_from(number).ok()),
        None => None,
    };
    let Some(an_hour) = an_hour else {
        let why = "Say how many answers there are to be in an hour at most (an_hour): a whole number, \
                   and null or 0 where there is to be no limit.";
        return Err(OrgRefusal::new(400, "invalid_limit", why));
    };
    Ok(Some(an_hour).filter(|an_hour| *an_hour > 0))
}

/// Whether more can come of it by `now` than by `was`, where `None` is as much as there is.
pub(in crate::org) fn allows_more<N: PartialOrd>(was: Option<N>, now: Option<N>) -> bool {
    match (was, now) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(was), Some(now)) => now > was,
    }
}

/// `POST …/limit` `{an_hour}`: how many turns the agents of this computer have in this room in an
/// hour at most, all of them together. What is asked beyond that waits. An agent that sits there may
/// set a limit, or a lower one. To lift or raise one is for the owner: in an app that is theirs and
/// that no agent uses, or in a turn of an agent's that they began.
async fn set(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let by = asker.who_acts(&app);
    by.may(&app, Wants::Into(&org_id))?;
    if !valid_room_id(&room_id) {
        return Err(no_such_room().into());
    }
    let an_hour = asked_for(&fields(&body)?)?;
    let by_an_agent = match by.0.agent_id() {
        Some(agent_id) => {
            let told_to = by.is_told_to(&app).await?;
            let seat = seat_in(&app, &org_id, &room_id, agent_id).await;
            if !told_to && seat.map_err(OrgRefusal::from)?.is_none() {
                let why = "An agent sets a limit for a room that it sits in, and this one does not \
                           sit there.";
                return Err(OrgRefusal::new(409, "not_in_room", why).into());
            }
            !told_to
        }
        None => false,
    };
    let (server, id) = (org_of(&app, &org_id)?.server(), room_id.clone());
    beside(move || known(&server, &id)).await?;
    let key = key(&org_id, &room_id);
    {
        let _one = app.org.rooms().changing.lock().await;
        let was = limit_of(&app, &key).await.map_err(OrgRefusal::from)?;
        if allows_more(was, an_hour) {
            if by_an_agent {
                let why = "There is a limit for this room already, and only the owner raises or \
                           lifts it: in an app, or by asking an agent of theirs for it in its own \
                           chat.";
                return Err(OrgRefusal::new(403, "owners_limit", why).into());
            }
            asker.is_confirmed(&app).await?;
        }
        let limit = an_hour.map(|an_hour| Limit {
            org_id: org_id.clone(),
            room_id: room_id.clone(),
            an_hour,
        });
        let bytes = limit.map(|limit| serde_json::to_vec(&limit)).transpose();
        let bytes = bytes.map_err(|why| OrgRefusal::new(503, "not_kept", why.to_string()))?;
        let kept = app.fleet.keep(LIMITS, key.clone(), bytes).await;
        kept.map_err(OrgRefusal::from)?;
    }
    let there = format!("{key}/");
    let turns = &app.org.rooms().turns;
    turns.look_again(|seat| seat.starts_with(&there));
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "answers_an_hour": an_hour,
    })))
}
