//! What happened in the organization, in the order it was committed. A change records its event in
//! its own transaction, so that neither is there without the other, and a stream that reads the
//! log can go on from any place in it.
use crate::artifacts::Access;
use crate::{now_ms, ApiError};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const ARTIFACT_CREATED: &str = "artifact_created";
pub const ARTIFACT_UPDATED: &str = "artifact_updated";
pub const ROOM_NOTICE: &str = "room_notice";
/// Something about a direct message changed that is not a message.
pub const DM_UPDATED: &str = "dm_updated";
/// Something that is somebody's own changed, and is theirs alone to hear of. `settings.sql` writes
/// it too.
pub const ME_UPDATED: &str = "me_updated";
/// Something about a call changed, or about its transcript.
pub const CALL_UPDATED: &str = "call_updated";
pub const ARTIFACT_DELETED: &str = "artifact_deleted";
/// Somebody may do more with an artifact than before, or less. `artifact_access.sql` writes it too.
pub const ACCESS_CHANGED: &str = "artifact_access_changed";

/// Something that holds for seconds, such as that an agent is at work. It is in no log: whoever is
/// not listening when it is said hears nothing of it.
#[derive(Debug, Clone)]
pub struct Passing {
    /// Whether they may read the room is asked when they are told.
    pub room_id: String,
    pub to: Vec<String>,
    pub event_type: &'static str,
    pub data: Value,
}

/// `room_id` is where the artifact came from. It need not be a room of this organization.
pub fn record_artifact(
    conn: &Connection,
    event_type: &str,
    artifact_id: &str,
    room_id: Option<&str>,
    data: &Value,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO org_events (event_type, artifact_id, room_id, at_ms, data_json)
         VALUES (?1, ?2, (SELECT id FROM rooms WHERE id = ?3), ?4, ?5)",
        params![event_type, artifact_id, room_id, now_ms(), data.to_string()],
    )?;
    Ok(())
}

/// Says that something happened in a room, and leaves what was said to the room's own stream.
/// `message` is the `seq` of the message that it is about. With an `audience`, only that member
/// hears it.
pub fn record_room_notice(
    conn: &Connection,
    org_id: &str,
    room_id: &str,
    notice: &str,
    message: Option<i64>,
    ts_ms: i64,
    audience: Option<&str>,
) -> Result<(), ApiError> {
    let data = json!({
        "org_id": org_id,
        "room_id": room_id,
        "notice": notice,
        "seq": message,
        "ts_ms": ts_ms,
    });
    conn.execute(
        "INSERT INTO org_events (event_type, room_id, message_seq, at_ms, audience_user_id, data_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            ROOM_NOTICE,
            room_id,
            message,
            ts_ms,
            audience,
            data.to_string()
        ],
    )?;
    Ok(())
}

/// Says what about a direct message is to be read again. What a person decided for themselves is
/// for their own devices, and they are the `audience`. Whoever does not know of it is not told.
pub fn record_dm_updated(
    conn: &Connection,
    org_id: &str,
    room_id: &str,
    change: &str,
    audience: Option<&str>,
) -> Result<(), ApiError> {
    let data = json!({"org_id": org_id, "room_id": room_id, "change": change});
    conn.execute(
        "INSERT INTO org_events (event_type, room_id, at_ms, audience_user_id, data_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![DM_UPDATED, room_id, now_ms(), audience, data.to_string()],
    )?;
    Ok(())
}

/// Says to somebody's devices, and to their Hosts, what of their own is to be read again.
pub fn record_me_updated(
    conn: &Connection,
    org_id: &str,
    user_id: &str,
    change: &str,
) -> Result<(), ApiError> {
    let data = json!({"org_id": org_id, "change": change});
    conn.execute(
        "INSERT INTO org_events (event_type, at_ms, audience_user_id, data_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![ME_UPDATED, now_ms(), user_id, data.to_string()],
    )?;
    Ok(())
}

/// Says that a call is to be read again. `at_ms` is when the call was made: whoever does not see
/// that one hears nothing of it later either.
pub fn record_call_updated(
    conn: &Connection,
    room_id: &str,
    data: &Value,
    at_ms: i64,
    audience: Option<&str>,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO org_events (event_type, room_id, at_ms, audience_user_id, data_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        CALL_UPDATED,
        room_id,
        at_ms,
        audience,
        data.to_string()
    ])?;
    Ok(())
}

/// Says that an artifact of a room is gone, to those who could read it. It hangs on the room, for
/// what hangs on the artifact is gone with it. `at_ms` is when the artifact was made.
pub fn record_artifact_deleted(
    conn: &Connection,
    room_id: &str,
    data: &Value,
    at_ms: i64,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO org_events (event_type, room_id, at_ms, data_json) VALUES (?1, ?2, ?3, ?4)",
        params![ARTIFACT_DELETED, room_id, at_ms, data.to_string()],
    )?;
    Ok(())
}

/// Says that an artifact that belonged to no room is gone, to one who could read it.
pub fn record_artifact_gone(
    conn: &Connection,
    org_id: &str,
    artifact_id: &str,
    by: &str,
    reader: &str,
) -> Result<(), ApiError> {
    let now = now_ms();
    let data = json!({
        "org_id": org_id,
        "room_id": null,
        "artifact_id": artifact_id,
        "deleted_by": by,
        "ts_ms": now,
    });
    record_for(conn, ARTIFACT_DELETED, reader, now, &data)
}

/// Says to somebody what they may do with an artifact from now on. What it is called is not in it,
/// for they may just have lost it.
pub fn record_access_changed(
    conn: &Connection,
    org_id: &str,
    artifact_id: &str,
    sharing_revision: i64,
    reader: &str,
    access: Access,
) -> Result<(), ApiError> {
    let now = now_ms();
    let data = json!({
        "org_id": org_id,
        "artifact_id": artifact_id,
        "access": access.min(Access::Edit).as_str(),
        "sharing_revision": sharing_revision,
        "ts_ms": now,
    });
    record_for(conn, ACCESS_CHANGED, reader, now, &data)
}

/// It hangs on nobody but the reader. On the artifact it would be gone with it, and be kept from
/// those who may not read it any more.
fn record_for(
    conn: &Connection,
    event_type: &str,
    reader: &str,
    now: i64,
    data: &Value,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
         VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![event_type, reader, now, data.to_string()])?;
    Ok(())
}

/// The place of the last event from before this time. `None`: the log does not go back that far.
/// Only of these is it sure that they say when they happened, and not how old something is.
pub fn place_before(conn: &Connection, ms: i64) -> Result<Option<i64>, ApiError> {
    let place = conn
        .prepare_cached(
            "SELECT seq FROM org_events
             WHERE event_type IN ('artifact_created', 'artifact_updated', 'room_notice')
               AND coalesce(at_ms, 0) < ?1
             ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([ms], |row| row.get(0))
        .optional()?;
    Ok(place)
}

/// The place of the latest event.
pub fn last_place(conn: &Connection) -> Result<i64, ApiError> {
    let place = conn
        .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM org_events")?
        .query_row([], |row| row.get(0))?;
    Ok(place)
}
