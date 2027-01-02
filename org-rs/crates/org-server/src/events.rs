//! The organization's stream. It tells each reader what was made and changed among what they may
//! read, and that something happened in the rooms they are in.
use crate::subscriptions::{self, Which};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::stream::{self, Stream};
use org_core::artifacts::Access;
use org_core::auth::Session;
use org_core::events::{
    last_place, Passing, ACCESS_CHANGED, ARTIFACT_DELETED, DM_UPDATED, ME_UPDATED,
};
use org_core::people::MEMBER_UPDATED;
use org_core::ringing::Listening;
use org_core::{artifacts, rooms, ApiError, AppState, Principal};
use org_rooms::is_shown;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;

/// How long a stream goes without looking whether its session still holds. The look also finds
/// what another server on the same data has added.
const IDLE_RECHECK: Duration = Duration::from_secs(1);
/// How many events that are not for this reader are passed over at a time. The database is held
/// for that long.
const PASSED_OVER: i64 = 500;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/events", get(stream_events))
}

#[derive(Deserialize)]
struct EventsQuery {
    after_seq: Option<i64>,
    /// Only what the agents of a Host asked for, with this subscription or with all of theirs.
    subscription: Option<String>,
    /// `yes`: the app shows a call that comes in. `no`: it does not.
    rings: Option<String>,
}

/// Something that happened, as the log has it.
#[derive(Clone)]
pub(crate) struct Logged {
    pub seq: i64,
    pub event_type: String,
    artifact_id: Option<String>,
    /// The room that it happened in, or that the artifact came from.
    pub room_id: Option<String>,
    pub message_seq: Option<i64>,
    /// `None` for one from before this was written down. It is as old as can be.
    at_ms: Option<i64>,
    /// The only one who hears it.
    audience: Option<String>,
    /// The only Host of theirs that does. They themselves do not.
    audience_host: Option<String>,
    pub data: String,
}

impl Logged {
    pub fn said(&self) -> Result<Value, ApiError> {
        Ok(serde_json::from_str(&self.data)?)
    }

    /// The artifact that it is about, if it is about one.
    pub fn artifact(&self) -> Result<Option<String>, ApiError> {
        Ok(match &self.artifact_id {
            Some(id) => Some(id.clone()),
            None => self.said()?["artifact_id"].as_str().map(str::to_string),
        })
    }

    /// The event as this reader is told it now. `None`: it is not for them.
    pub fn told_to(self, conn: &Connection, reader: &Principal) -> Result<Option<Self>, ApiError> {
        if !self.is_for(conn, reader)? {
            return Ok(None);
        }
        self.for_reader(conn, reader).map(Some)
    }

    fn is_for(&self, conn: &Connection, reader: &Principal) -> Result<bool, ApiError> {
        if let Some(host) = &self.audience_host {
            // Nothing may let it into the room. It knows of that one, for its agent was there or
            // asked to be.
            let is_it = reader.host_id.as_ref() == Some(host) && !reader.is_runner;
            return Ok(is_it && self.audience.as_ref() == Some(&reader.user_id));
        }
        if let Some(member) = &self.audience {
            // What somebody may still do with an artifact, and what they decided for themselves, is
            // for their Hosts to know too. Anything else is only for the devices that are theirs.
            let for_hosts = [ACCESS_CHANGED, ARTIFACT_DELETED, ME_UPDATED];
            let for_hosts = for_hosts.contains(&&*self.event_type);
            if *member != reader.user_id || !(for_hosts || reader.is_human()) {
                return Ok(false);
            }
            if for_hosts {
                return Ok(true);
            }
        }
        if let Some(artifact) = &self.artifact_id {
            return artifacts::is_readable(conn, reader, artifact);
        }
        match &self.room_id {
            Some(room) => {
                let Some(access) = rooms::entered(conn, reader, room)? else {
                    return Ok(false);
                };
                let at = self.at_ms.unwrap_or(0);
                Ok(access.since.admits(self.message_seq, at)
                    && (self.event_type != DM_UPDATED || is_shown(conn, reader, room, &access)?))
            }
            // Of a type that this server does not know, nobody can say whom it is for.
            None => Ok(self.event_type == MEMBER_UPDATED && !reader.is_external_guest()),
        }
    }

    /// Promises nobody more than they may do by now. A Host that the organization manages may also
    /// do less than whoever it works for.
    fn for_reader(mut self, conn: &Connection, reader: &Principal) -> Result<Self, ApiError> {
        if self.event_type != ACCESS_CHANGED {
            return Ok(self);
        }
        let mut said = self.said()?;
        let word = said["access"].as_str().unwrap_or_default();
        if word != Access::None.as_str() {
            let id = said["artifact_id"].as_str().unwrap_or_default();
            let now =
                artifacts::placed(conn, id, |artifact| artifacts::seen(conn, reader, artifact))?;
            let access = Access::from_column(word).min(now.unwrap_or(Access::None));
            said["access"] = json!(access.as_str());
            self.data = said.to_string();
        }
        Ok(self)
    }
}

pub(crate) enum Next {
    Told(Logged),
    /// None of those looked at were to be told, and there may be more after this place.
    PassedOver(i64),
    Nothing,
}

/// The first event after `place` that there is something to tell of.
pub(crate) fn look(
    conn: &Connection,
    place: i64,
    tell: impl Fn(Logged) -> Result<Option<Logged>, ApiError>,
) -> Result<Next, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT seq, event_type, artifact_id, room_id, message_seq, at_ms, audience_user_id,
                audience_host_id, data_json
         FROM org_events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![place, PASSED_OVER])?;
    let mut next = Next::Nothing;
    while let Some(row) = rows.next()? {
        let event = Logged {
            seq: row.get(0)?,
            event_type: row.get(1)?,
            artifact_id: row.get(2)?,
            room_id: row.get(3)?,
            message_seq: row.get(4)?,
            at_ms: row.get(5)?,
            audience: row.get(6)?,
            audience_host: row.get(7)?,
            data: row.get(8)?,
        };
        let seq = event.seq;
        if let Some(event) = tell(event)? {
            return Ok(Next::Told(event));
        }
        next = Next::PassedOver(seq);
    }
    Ok(next)
}

struct Feed {
    state: AppState,
    session: Session,
    reader: String,
    only: Option<Which>,
    /// The last event that was told or passed over.
    place: i64,
    changed: watch::Receiver<()>,
    passing: broadcast::Receiver<Passing>,
    opened: bool,
    /// Only an app of somebody's own can ring.
    _listening: Option<Listening>,
}

impl Feed {
    /// Whether this is for somebody themselves, who knows the room. `None`: the stream is over.
    fn hears(&self, passing: &Passing) -> Option<bool> {
        if self.only.is_some() || !passing.to.contains(&self.reader) {
            return Some(false);
        }
        let hears = self.session.read(&self.state.db, |conn, reader| {
            let room = &passing.room_id;
            Ok(match rooms::entered(conn, &reader, room)? {
                Some(access) => reader.is_person() && is_shown(conn, &reader, room, &access)?,
                None => false,
            })
        });
        hears.ok()
    }

    async fn next(&mut self) -> Option<Event> {
        if !self.opened {
            // A client that is cut off before the first event has a place to go on from too.
            self.opened = true;
            return Some(Event::default().id(self.place.to_string()).comment("open"));
        }
        loop {
            // The right to an event is that of the moment it is told, so both are read at once.
            // Without the session the stream ends.
            let next = self.session.read(&self.state.db, |conn, reader| {
                if reader.user_id != self.reader {
                    return Ok(None);
                }
                let Some(which) = &self.only else {
                    return look(conn, self.place, |event| event.told_to(conn, &reader)).map(Some);
                };
                // Nobody waits any more for what a subscription asked for that was ended.
                let Some(asked) = subscriptions::of(conn, &reader, which)? else {
                    return Ok(None);
                };
                let tell = |event| subscriptions::tell(conn, &reader, &asked, event);
                look(conn, self.place, tell).map(Some)
            });
            match next.ok().flatten()? {
                Next::Told(event) => {
                    self.place = event.seq;
                    let told = Event::default().id(event.seq.to_string());
                    return Some(told.event(event.event_type).data(event.data));
                }
                Next::PassedOver(place) => {
                    self.place = place;
                    self.state.db.others_first().await;
                }
                Next::Nothing => {
                    let waits = timeout(IDLE_RECHECK, async {
                        tokio::select! {
                            _ = self.changed.changed() => None,
                            passing = self.passing.recv() => passing.ok(),
                        }
                    });
                    let Ok(Some(passing)) = waits.await else {
                        continue;
                    };
                    if self.hears(&passing)? {
                        // It has no place in the log to go on from.
                        let told = Event::default().event(passing.event_type);
                        return Some(told.data(passing.data.to_string()));
                    }
                }
            }
        }
    }
}

async fn stream_events(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok()?.trim().parse::<i64>().ok())
        .or(query.after_seq);
    let only = query.subscription.map(Which::named);
    let rings = match query.rings.as_deref() {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        _ => None,
    };
    // Before the log is read, so that nothing is added unnoticed.
    let (changed, passing) = (state.org_events.subscribe(), state.passing.subscribe());
    let (reader, place) = session.read(&state.db, |conn, reader| {
        if let Some(which) = &only {
            subscriptions::of(conn, &reader, which)?.ok_or_else(subscriptions::not_found)?;
        }
        // Without a place to go on from it starts with what comes after now, and so it does with
        // one that this log has not come to: that is from another log.
        let last = last_place(conn)?;
        let place = last_event_id.map_or(last, |place| place.min(last));
        Ok((reader, place))
    })?;
    let device = reader.device_id.as_ref().filter(|_| reader.is_person());
    let listening = device.map(|device| state.listeners.add(device, rings));
    let feed = Feed {
        state,
        session,
        reader: reader.user_id,
        only,
        place,
        changed,
        passing,
        opened: false,
        _listening: listening,
    };
    let events = stream::unfold(feed, |mut feed| async move {
        let event = feed.next().await?;
        Some((Ok(event), feed))
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}
