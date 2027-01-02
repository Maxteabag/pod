//! What is new to somebody in a room, and how far they have read there.
use crate::files::{File, Files};
use crate::messages::{latest, OF_OTHERS};
use axum::extract::{Path, State};
use axum::routing::put;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{record_dm_updated, record_room_notice};
use org_core::rooms::{last_seq, room_access, Kind, RoomAccess, Since};
use org_core::{now_ms, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/rooms/{id}/read", put(read))
}

/// The latest message of a room, as a list shows it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Last {
    seq: i64,
    from_user_id: String,
    from_display_name: String,
    from_agent: Option<String>,
    written_by_agent: Option<String>,
    preview: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files: Vec<File>,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Reading {
    pub last_message: Option<Last>,
    /// `None` for whoever only looks on: a Host, and an administrator who is not in the room.
    pub last_read_seq: Option<i64>,
    pub unread: Option<i64>,
}

impl Reading {
    /// Of a room in which nobody has said anything yet.
    pub fn begun(who: &Principal) -> Self {
        let none = who.is_human().then_some(0);
        Self {
            last_message: None,
            last_read_seq: none,
            unread: none,
        }
    }

    pub fn of(
        conn: &Connection,
        files: &mut Files<'_>,
        who: &Principal,
        room_id: &str,
        access: &RoomAccess,
    ) -> Result<Self, ApiError> {
        let last_message = match latest(conn, room_id, access.since)? {
            Some(last) => Some(Last {
                preview: last.preview(),
                files: files.named(&last.artifacts)?,
                seq: last.seq,
                from_user_id: last.from_user_id,
                from_display_name: last.from_display_name,
                from_agent: last.from_agent,
                written_by_agent: last.written_by_agent,
                ts_ms: last.ts_ms,
            }),
            None => None,
        };
        let (mut last_read_seq, mut is_new) = (None, None);
        if access.is_in && who.is_human() {
            let read = last_read(conn, room_id, &who.user_id)?;
            last_read_seq = Some(read);
            is_new = Some(unread(conn, room_id, &who.user_id, access.since, read)?);
        }
        Ok(Self {
            last_message,
            last_read_seq,
            unread: is_new,
        })
    }
}

/// The number of the last message that this member has seen.
pub(crate) fn last_read(conn: &Connection, room_id: &str, user_id: &str) -> Result<i64, ApiError> {
    let read = conn
        .prepare_cached("SELECT last_read_seq FROM room_prefs WHERE room_id = ?1 AND user_id = ?2")?
        .query_row([room_id, user_id], |row| row.get(0))
        .optional()?;
    Ok(read.unwrap_or(0))
}

/// So many unread messages are counted in one room. Nobody reads the difference, and the count of
/// a room that somebody never opens would take longer and longer.
const COUNTED: i64 = 1000;

/// How many messages of others the reader has not seen yet.
fn unread(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    since: Since,
    last_read_seq: i64,
) -> Result<i64, ApiError> {
    let count = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM (SELECT 1 FROM room_messages
             WHERE room_id = ?1 AND seq > ?2 AND ts_ms >= ?3 AND {OF_OTHERS} LIMIT {COUNTED})"
        ))?
        .query_row(
            params![room_id, last_read_seq.max(since.seq), since.ms, user_id],
            |row| row.get(0),
        )?;
    Ok(count)
}

#[derive(Debug, Deserialize)]
struct ReadRequest {
    seq: i64,
}

async fn read(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(req): Json<ReadRequest>,
) -> Result<Json<Value>, ApiError> {
    let (answer, moved) = session.write(&state.db, |conn, who| {
        let access = room_access(conn, &who, &room_id)?;
        let who = match access.kind {
            Kind::Dm => Session::require_person(who)?,
            Kind::Group => Session::require_app(who)?,
        };
        if !access.is_in {
            // An app says it of every room that somebody looks at, and here they only look on.
            let answer = json!({"room_id": room_id, "last_read_seq": null, "unread": null});
            return Ok((answer, false));
        }
        let before = last_read(conn, &room_id, &who.user_id)?;
        // It only goes on, and not past what there is.
        let read = req.seq.min(last_seq(conn, &room_id)?).max(before);
        if read > before {
            conn.execute(
                "INSERT INTO room_prefs (room_id, user_id, last_read_seq) VALUES (?1, ?2, ?3)
                 ON CONFLICT (room_id, user_id) DO UPDATE SET last_read_seq = excluded.last_read_seq",
                params![room_id, who.user_id, read],
            )?;
            // Nobody hears it but the devices of their own.
            let (org, own) = (&state.org_id, Some(who.user_id.as_str()));
            match access.kind {
                Kind::Dm => record_dm_updated(conn, org, &room_id, "read", own)?,
                Kind::Group => {
                    record_room_notice(conn, org, &room_id, "read", None, now_ms(), own)?;
                }
            }
        }
        let unread = unread(conn, &room_id, &who.user_id, access.since, read)?;
        let answer = json!({"room_id": room_id, "last_read_seq": read, "unread": unread});
        Ok((answer, read > before))
    })?;
    if moved {
        state.org_events.send_replace(());
    }
    Ok(Json(answer))
}
