//! What happens in a room, while it happens.
use crate::files::Files;
use crate::messages::{page, Between};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::stream::{self, Stream, StreamExt};
use org_core::events::{last_place, ARTIFACT_UPDATED};
use org_core::rooms::{last_seq, room_access, Since};
use org_core::{artifacts, auth::Session, ApiError, AppState, RoomSseEvent};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;
use std::convert::Infallible;
use std::time::Duration;
use tokio::time::timeout;
use tokio_stream::wrappers::BroadcastStream;

const IDLE_RECHECK: Duration = Duration::from_secs(1);
const PAGE: usize = 500;

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/rooms/{id}/events", get(stream_events))
}

#[derive(Deserialize)]
struct EventsQuery {
    after_seq: Option<i64>,
    /// The events that the app knows, with commas between them.
    #[serde(default)]
    knows: String,
}

/// The events that a subscriber is sent. An app can take one that is newer than itself for
/// another, so it says which it knows. Everybody is sent the messages and a stop.
struct Known {
    named: String,
    /// The first apps for Android take all but a stop for a message, and cannot say what they know.
    is_android: bool,
}

impl Known {
    fn of(named: String, headers: &HeaderMap) -> Self {
        let app = headers.get(header::USER_AGENT);
        Self {
            named,
            is_android: app.is_some_and(|app| app.as_bytes().starts_with(b"okhttp/")),
        }
    }

    fn has(&self, event: &RoomSseEvent) -> bool {
        match event.event_type.as_str() {
            "message" | "room-stopped" => true,
            // Older than the question what an app knows, so others need not say it.
            ARTIFACT_UPDATED if !self.is_android => true,
            other => self.named.split(',').any(|name| name.trim() == other),
        }
    }
}

fn to_sse_event(ev: RoomSseEvent) -> Event {
    Event::default()
        .event(ev.event_type)
        .id(ev.id)
        .json_data(ev.data)
        .unwrap_or_else(|_| Event::default().data("{}"))
}

/// A message, or a change to an artifact that was made in the room.
struct Item {
    /// Its place in the log.
    place: i64,
    message: Option<i64>,
    data: Value,
}

/// A room's events for one subscriber. The messages and the changes to its artifacts come from
/// what is stored, in the order it was committed and each once; what is broadcast only says that
/// there is more. So neither a long absence nor a subscriber slower than the broadcast queue
/// leaves any out.
struct Feed {
    state: AppState,
    room_id: String,
    /// Where the subscriber's view of the room begins.
    since: Since,
    /// The last message handed on.
    sent: i64,
    /// The place in the log of the last change handed on.
    noted: i64,
    behind: bool,
    page: std::vec::IntoIter<Item>,
    live: BroadcastStream<RoomSseEvent>,
}

impl Feed {
    /// What comes next, in the order it was committed.
    fn load(&self, conn: &Connection) -> Result<Vec<Item>, ApiError> {
        let mut items = Vec::new();
        let mut place_of =
            conn.prepare_cached("SELECT seq FROM org_events WHERE message_seq = ?1")?;
        // A message that an older server took is not in the log. It stays behind the one before it.
        let mut place = 0;
        let part = Between {
            after: self.sent,
            ..Between::ALL
        };
        let said = page(conn, &self.room_id, self.since, part, PAGE, false)?;
        for message in said.rows {
            let logged = place_of.query_row([message.seq], |row| row.get(0));
            place = logged.optional()?.unwrap_or(place);
            items.push(Item {
                place,
                message: Some(message.seq),
                data: serde_json::to_value(message)?,
            });
        }
        // Where there may be more of the same after the last one, what the other has from there on
        // waits for the next page.
        let end = |page: &[Item], has_more: bool| match page.last() {
            Some(last) if has_more => last.place,
            _ => i64::MAX,
        };
        let mut stmt = conn.prepare_cached(
            "SELECT seq, data_json FROM org_events
             WHERE room_id = ?1 AND event_type = ?2 AND seq > ?3 AND seq <= ?4
             ORDER BY seq LIMIT ?5",
        )?;
        let mut rows = stmt.query(params![
            self.room_id,
            ARTIFACT_UPDATED,
            self.noted,
            end(&items, said.has_more),
            PAGE
        ])?;
        let mut changes = Vec::new();
        while let Some(row) = rows.next()? {
            changes.push(Item {
                place: row.get(0)?,
                message: None,
                data: serde_json::from_str(&row.get::<_, String>(1)?)?,
            });
        }
        let until = end(&changes, changes.len() == PAGE);
        items.retain(|item| item.place <= until);
        items.append(&mut changes);
        items.sort_by_key(|item| item.place);
        Ok(items)
    }

    // Dropped while it waits, as the recheck below does, it has lost nothing.
    async fn next(&mut self) -> Option<RoomSseEvent> {
        loop {
            if let Some(item) = self.page.next() {
                let event_type = match item.message {
                    Some(seq) => {
                        self.sent = seq;
                        "message"
                    }
                    None => {
                        self.noted = item.place;
                        ARTIFACT_UPDATED
                    }
                };
                // The place to go on from is always that of a message.
                return Some(RoomSseEvent {
                    event_type: event_type.to_string(),
                    id: self.sent.to_string(),
                    data: item.data,
                });
            }
            if self.behind {
                // Where it cannot be read the stream ends, and the client asks again from here.
                let page = self.state.db.with_conn(|conn| {
                    let snapshot = conn.unchecked_transaction()?;
                    self.load(&snapshot)
                });
                let page = page.ok()?;
                self.behind = !page.is_empty();
                self.page = page.into_iter();
                continue;
            }
            match self.live.next().await? {
                Ok(event) if event.event_type == "message" => {
                    let seq = event.id.parse::<i64>().ok();
                    self.behind = seq.is_none_or(|seq| seq > self.sent);
                }
                Ok(event) if event.event_type == ARTIFACT_UPDATED => self.behind = true,
                Ok(event) => return Some(event),
                // The queue ran over. A stop among what it dropped is over too: only a resumed
                // room takes the messages that pushed it out.
                Err(_) => self.behind = true,
            }
        }
    }
}

/// Wakes the streams of a room, once a change to an artifact that was made in it is in the log.
pub fn artifact_changed(state: &AppState, room_id: &str) {
    state.room_events.publish(
        room_id,
        RoomSseEvent {
            event_type: ARTIFACT_UPDATED.to_string(),
            id: String::new(),
            data: Value::Null,
        },
    );
}

async fn stream_events(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .or(query.after_seq);
    let known = Known::of(query.knows, &headers);

    // Subscribe before the history is read, so that a message committed meanwhile is in one or the
    // other. Without a place to go on from, the stream starts with what comes after now.
    let (subscriber, since, live, sent, noted) = session.read(&state.db, |conn, principal| {
        let since = room_access(conn, &principal, &room_id)?.since;
        let live = BroadcastStream::new(state.room_events.subscribe(&room_id));
        let (sent, noted) = match last_event_id {
            // Whatever changed after that message may not have arrived. It is told once more.
            Some(seq) => (
                seq,
                conn.query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM org_events WHERE message_seq =
                         (SELECT MAX(seq) FROM room_messages WHERE room_id = ?1 AND seq <= ?2)",
                    params![room_id, seq],
                    |r| r.get(0),
                )?,
            ),
            None => (last_seq(conn, &room_id)?, last_place(conn)?),
        };
        Ok((principal.user_id, since, live, sent, noted))
    })?;
    let events = Feed {
        state: state.clone(),
        room_id: room_id.clone(),
        since,
        sent,
        noted,
        behind: true,
        page: Vec::new().into_iter(),
        live,
    };
    // The event as this subscriber is told it, if they may have it, or nothing where the stream is
    // over for them.
    let told = move |event: Option<RoomSseEvent>| {
        let checked = session.read(&state.db, |conn, current| {
            let access = room_access(conn, &current, &room_id)?;
            if current.user_id != subscriber {
                return Ok(None);
            }
            let Some(mut event) = event else {
                return Ok(Some(None));
            };
            let data = &mut event.data;
            let is_readable = match event.event_type.as_str() {
                ARTIFACT_UPDATED => {
                    let id = data["artifact_id"].as_str().unwrap_or_default();
                    artifacts::is_readable(conn, &current, id)?
                }
                "message" => {
                    let named: Vec<String> = serde_json::from_value(data["artifacts"].clone())?;
                    let files = Files::of(conn, &current).named(&named)?;
                    if !files.is_empty() {
                        data["files"] = serde_json::to_value(files)?;
                    }
                    // Where the view begins may have changed since the page was read.
                    let said_at = data["ts_ms"].as_i64().unwrap_or_default();
                    access.since.admits(data["seq"].as_i64(), said_at)
                }
                _ => true,
            };
            Ok(Some(is_readable.then_some(event)))
        });
        checked.ok().flatten()
    };

    // Check at the response boundary, including each buffered replay or live
    // event. A quiet room has no broadcasts to wake a revoked subscription.
    let start = (events, known, told);
    let checked = stream::unfold(start, |(mut events, known, told)| async move {
        loop {
            let event = match timeout(IDLE_RECHECK, events.next()).await {
                Ok(next) => Some(next?),
                Err(_) => None,
            };
            let event = event.filter(|event| known.has(event));
            if let Some(event) = told(event)? {
                return Some((Ok(to_sse_event(event)), (events, known, told)));
            }
        }
    });
    Ok(Sse::new(checked).keep_alive(KeepAlive::default()))
}
