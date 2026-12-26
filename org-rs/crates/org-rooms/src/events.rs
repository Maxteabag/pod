use super::access::authorize_room;
use super::{load_messages_after, RoomMessage};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{self, Stream, StreamExt};
use org_core::{auth::Session, ApiError, AppState, RoomSseEvent};
use serde::Deserialize;
use serde_json::Value;
use std::convert::Infallible;
use std::time::Duration;
use tokio::time::timeout;
use tokio_stream::wrappers::BroadcastStream;

const IDLE_RECHECK: Duration = Duration::from_secs(1);
const PAGE: i64 = 500;

#[derive(Deserialize)]
pub(super) struct EventsQuery {
    after_seq: Option<i64>,
}

fn to_sse_event(ev: RoomSseEvent) -> Event {
    Event::default()
        .event(ev.event_type)
        .id(ev.id)
        .json_data(ev.data)
        .unwrap_or_else(|_| Event::default().data("{}"))
}

/// A room's events for one subscriber. The messages come from the stored history, in order and
/// each once; what is broadcast only says that there are more. So neither a long absence nor a
/// subscriber slower than the broadcast queue leaves any out.
struct Feed {
    state: AppState,
    room_id: String,
    /// The last message handed on.
    sent: i64,
    behind: bool,
    page: std::vec::IntoIter<RoomMessage>,
    live: BroadcastStream<RoomSseEvent>,
}

impl Feed {
    // Dropped while it waits, as the recheck below does, it has lost nothing.
    async fn next(&mut self) -> Option<RoomSseEvent> {
        loop {
            if let Some(message) = self.page.next() {
                self.sent = message.seq;
                return Some(RoomSseEvent {
                    event_type: "message".to_string(),
                    id: message.seq.to_string(),
                    data: serde_json::to_value(message).unwrap_or(Value::Null),
                });
            }
            if self.behind {
                // Where it cannot be read the stream ends, and the client asks again from here.
                let page = self
                    .state
                    .db
                    .with_conn(|conn| load_messages_after(conn, &self.room_id, self.sent, PAGE))
                    .ok()?;
                self.behind = !page.is_empty();
                self.page = page.into_iter();
                continue;
            }
            match self.live.next().await? {
                Ok(event) if event.event_type != "message" => return Some(event),
                Ok(event) => {
                    let seq = event.id.parse::<i64>().ok();
                    self.behind = seq.is_none_or(|seq| seq > self.sent);
                }
                // The queue ran over. A stop among what it dropped is over too: only a resumed
                // room takes the messages that pushed it out.
                Err(_) => self.behind = true,
            }
        }
    }
}

pub(super) async fn stream_events(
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

    // Subscribe before the history is read, so that a message committed meanwhile is in one or the
    // other. Without a place to go on from, the stream starts with what comes after now.
    let (subscriber, live, sent) = session.read(&state.db, |conn, principal| {
        authorize_room(conn, &principal, &room_id)?;
        let live = BroadcastStream::new(state.room_events.subscribe(&room_id));
        let sent = match last_event_id {
            Some(seq) => seq,
            None => conn.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM room_messages WHERE room_id = ?1",
                [&room_id],
                |r| r.get(0),
            )?,
        };
        Ok((principal.user_id, live, sent))
    })?;
    let events = Feed {
        state: state.clone(),
        room_id: room_id.clone(),
        sent,
        behind: true,
        page: Vec::new().into_iter(),
        live,
    };
    let allowed = move || {
        session
            .read(&state.db, |conn, current| {
                authorize_room(conn, &current, &room_id)?;
                Ok(current.user_id == subscriber)
            })
            .unwrap_or(false)
    };

    // Check at the response boundary, including each buffered replay or live
    // event. A quiet room has no broadcasts to wake a revoked subscription.
    let checked = stream::unfold((events, allowed), |(mut events, allowed)| async move {
        loop {
            let event = match timeout(IDLE_RECHECK, events.next()).await {
                Ok(next) => Some(next?),
                Err(_) => None,
            };
            if !allowed() {
                return None;
            }
            if let Some(event) = event {
                return Some((Ok(to_sse_event(event)), (events, allowed)));
            }
        }
    });
    Ok(Sse::new(checked).keep_alive(KeepAlive::default()))
}
