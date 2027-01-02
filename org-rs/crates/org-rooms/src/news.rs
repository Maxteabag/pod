//! What a phone tells somebody of a room while its app is not running.
use crate::dms;
use crate::messages::RoomMessage;
use crate::prefs::{Prefs, ALL, NONE};
use crate::reading::last_read;
use org_core::rooms::{self, Kind};
use org_core::ApiError;
use rusqlite::{params, Connection, OptionalExtension};

pub struct News {
    pub message: RoomMessage,
    /// What the room is called, and what the message is to them. `None`: it is between two people.
    pub room: Option<(String, Meant)>,
}

/// Whether a message in a room is meant for somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meant {
    ByName,
    AsAnAnswer,
    ForAll,
}

/// The latest message that somebody has not seen and wants to hear of, for a device of theirs that
/// reads direct messages from `since_ms` on.
pub fn news(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    since_ms: i64,
    now: i64,
) -> Result<Option<News>, ApiError> {
    match rooms::kind_of(conn, room_id)? {
        Some(Kind::Group) => of_a_group(conn, room_id, user_id, now),
        Some(Kind::Dm) => {
            let message = dms::news(conn, room_id, user_id, since_ms, now)?;
            Ok(message.map(|message| News {
                message,
                room: None,
            }))
        }
        None => Ok(None),
    }
}

fn of_a_group(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    now: i64,
) -> Result<Option<News>, ApiError> {
    let prefs = Prefs::load(conn, room_id, user_id)?;
    let is_in = conn
        .prepare_cached("SELECT 1 FROM room_people WHERE room_id = ?1 AND user_id = ?2")?
        .exists([room_id, user_id])?;
    if !is_in || prefs.hears() == NONE || prefs.is_muted(now) {
        return Ok(None);
    }
    let read = last_read(conn, room_id, user_id)?;
    let meant: Option<(i64, bool)> = conn
        .prepare_cached(
            "SELECT seq, is_answer FROM room_mentions
             WHERE room_id = ?1 AND user_id = ?2 AND seq > ?3 ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![room_id, user_id, read], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let message = match (prefs.hears() == ALL, meant) {
        (true, _) => RoomMessage::unread(conn, room_id, user_id, read, 0)?,
        (false, Some((seq, _))) => Some(RoomMessage::load(conn, seq)?),
        (false, None) => None,
    };
    let Some(message) = message else {
        return Ok(None);
    };
    let meant = match meant.filter(|(seq, _)| *seq == message.seq) {
        Some((_, true)) => Meant::AsAnAnswer,
        Some((_, false)) => Meant::ByName,
        None => Meant::ForAll,
    };
    let name = rooms::name_of(conn, room_id)?.unwrap_or_default();
    Ok(Some(News {
        message,
        room: Some((name, meant)),
    }))
}
