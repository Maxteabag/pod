//! What happened in the organization, in the order it was committed. A change records its event in
//! its own transaction, so that neither is there without the other, and a stream that reads the
//! log can go on from any place in it.
use crate::ApiError;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub const ARTIFACT_CREATED: &str = "artifact_created";
pub const ARTIFACT_UPDATED: &str = "artifact_updated";
pub const ROOM_NOTICE: &str = "room_notice";

/// `room_id` is where the artifact came from. It need not be a room of this organization.
pub fn record_artifact(
    conn: &Connection,
    event_type: &str,
    artifact_id: &str,
    room_id: Option<&str>,
    data: &Value,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO org_events (event_type, artifact_id, room_id, data_json)
         VALUES (?1, ?2, (SELECT id FROM rooms WHERE id = ?3), ?4)",
        params![event_type, artifact_id, room_id, data.to_string()],
    )?;
    Ok(())
}

/// Says that something happened in a room, and leaves what was said to the room's own stream.
/// `message` is the `seq` of the message that it is about.
pub fn record_room_notice(
    conn: &Connection,
    org_id: &str,
    room_id: &str,
    notice: &str,
    message: Option<i64>,
    ts_ms: i64,
) -> Result<(), ApiError> {
    let data = json!({
        "org_id": org_id,
        "room_id": room_id,
        "notice": notice,
        "seq": message,
        "ts_ms": ts_ms,
    });
    conn.execute(
        "INSERT INTO org_events (event_type, room_id, message_seq, data_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![ROOM_NOTICE, room_id, message, data.to_string()],
    )?;
    Ok(())
}

/// The place of the latest event.
pub fn last_place(conn: &Connection) -> Result<i64, ApiError> {
    let place = conn
        .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM org_events")?
        .query_row([], |row| row.get(0))?;
    Ok(place)
}
