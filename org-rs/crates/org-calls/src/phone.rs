//! What there is to tell somebody of a call while their app is not running.
use crate::rules::{Media, State};
use crate::store;
use org_core::people::Profile;
use org_core::ApiError;
use rusqlite::Connection;

pub struct Ring {
    pub room_id: String,
    pub caller_name: String,
    pub media: &'static str,
    /// Until when it rings. `None`: it did, and nobody answered.
    pub until: Option<i64>,
}

/// Finds what there is to tell this person at the time `now`, on a device that sees what was since
/// `since_ms`. `None`: nothing, for they answered, or it is not they who are called.
pub fn ring(
    conn: &Connection,
    call_id: &str,
    user_id: &str,
    since_ms: i64,
    now: i64,
) -> Result<Option<Ring>, ApiError> {
    let Some(kept) = store::find(conn, call_id)? else {
        return Ok(None);
    };
    let call = kept.now(now).call;
    if call.callee().user_id != user_id || call.created_at < since_ms {
        return Ok(None);
    }
    let until = match call.state {
        State::Ringing if !call.silent => Some(call.expires_at),
        State::Missed | State::Cancelled => None,
        _ => return Ok(None),
    };
    let caller = Profile::load(conn, &call.caller().user_id)?;
    Ok(caller.map(|caller| Ring {
        room_id: call.room_id,
        caller_name: caller.display_name,
        media: Media::as_str(call.media),
        until,
    }))
}
