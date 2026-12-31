//! The organization's stream. It tells each reader what was made and changed among what they may
//! read, and that something happened in the rooms they are in.
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::stream::{self, Stream};
use org_core::artifacts::Access;
use org_core::auth::Session;
use org_core::events::{last_place, ACCESS_CHANGED, ARTIFACT_DELETED};
use org_core::people::MEMBER_UPDATED;
use org_core::{artifacts, rooms, ApiError, AppState, Principal};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;
use tokio::sync::watch;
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
}

struct Logged {
    seq: i64,
    event_type: String,
    artifact_id: Option<String>,
    room_id: Option<String>,
    message_seq: Option<i64>,
    /// `None` for one from before this was written down. It is as old as can be.
    at_ms: Option<i64>,
    /// The only one who hears it.
    audience: Option<String>,
    data: String,
}

impl Logged {
    fn is_for(&self, conn: &Connection, reader: &Principal) -> Result<bool, ApiError> {
        if let Some(member) = &self.audience {
            // What somebody may still do with an artifact is for their Hosts to know too. Anything
            // else is only for the devices that are theirs.
            let is_access = [ACCESS_CHANGED, ARTIFACT_DELETED].contains(&&*self.event_type);
            if *member != reader.user_id || !(is_access || reader.is_human()) {
                return Ok(false);
            }
            if is_access {
                return Ok(true);
            }
        }
        if let Some(artifact) = &self.artifact_id {
            return artifacts::is_readable(conn, reader, artifact);
        }
        match &self.room_id {
            Some(room) => {
                let entered = rooms::entered(conn, reader, room)?;
                let at = self.at_ms.unwrap_or(0);
                Ok(entered.is_some_and(|room| room.since.admits(self.message_seq, at)))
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
        let mut said: Value = serde_json::from_str(&self.data)?;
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

enum Next {
    Told(Logged),
    /// None of those looked at were for this reader, and there are more.
    PassedOver(i64),
    Nothing,
}

/// The first event after `place` that is for this reader.
fn look(conn: &Connection, reader: &Principal, place: i64) -> Result<Next, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT seq, event_type, artifact_id, room_id, message_seq, at_ms, audience_user_id,
                data_json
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
            data: row.get(7)?,
        };
        if event.is_for(conn, reader)? {
            return Ok(Next::Told(event.for_reader(conn, reader)?));
        }
        next = Next::PassedOver(event.seq);
    }
    Ok(next)
}

struct Feed {
    state: AppState,
    session: Session,
    reader: String,
    /// The last event that was told or passed over.
    place: i64,
    changed: watch::Receiver<()>,
    opened: bool,
}

impl Feed {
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
                look(conn, &reader, self.place).map(Some)
            });
            match next.ok().flatten()? {
                Next::Told(event) => {
                    self.place = event.seq;
                    let told = Event::default().id(event.seq.to_string());
                    return Some(told.event(event.event_type).data(event.data));
                }
                Next::PassedOver(place) => {
                    self.place = place;
                    tokio::task::yield_now().await;
                }
                Next::Nothing => {
                    let _ = timeout(IDLE_RECHECK, self.changed.changed()).await;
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
    // Before the log is read, so that nothing is added unnoticed.
    let changed = state.org_events.subscribe();
    let (reader, place) = session.read(&state.db, |conn, reader| {
        // Without a place to go on from it starts with what comes after now, and so it does with
        // one that this log has not come to: that is from another log.
        let last = last_place(conn)?;
        let place = last_event_id.map_or(last, |place| place.min(last));
        Ok((reader.user_id, place))
    })?;
    let feed = Feed {
        state,
        session,
        reader,
        place,
        changed,
        opened: false,
    };
    let events = stream::unfold(feed, |mut feed| async move {
        let event = feed.next().await?;
        Some((Ok(event), feed))
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}
