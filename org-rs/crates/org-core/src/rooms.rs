//! Who may enter a room, and from when on they see what is in it. Everything that hangs on a room
//! asks here: its messages and events, its files and artifacts, its agents and its calls. A direct
//! message has a rule of its own, in which neither a role nor a group has any say.
use crate::auth::{app_update_required, device_not_approved, Session};
use crate::db::add_columns;
use crate::devices::DeviceKind;
use crate::{get_meta_conn, now_ms, set_meta_conn, settings, ApiError, Principal};
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Group,
    /// A direct message, between two people.
    Dm,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Dm => "dm",
        }
    }
}

/// Where the view of a room begins. What came before is closed to this reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Since {
    /// The last message that is not theirs to see.
    pub seq: i64,
    pub ms: i64,
}

impl Since {
    pub const START: Self = Self { seq: 0, ms: 0 };

    /// Whether they see what happened at this time, or this message.
    pub fn admits(self, message: Option<i64>, at_ms: i64) -> bool {
        at_ms >= self.ms && message.is_none_or(|seq| seq > self.seq)
    }
}

/// A room, as it is to somebody who may enter it.
#[derive(Debug, Clone)]
pub struct RoomAccess {
    pub kind: Kind,
    pub max_hops: i64,
    pub stopped: bool,
    pub is_guest: bool,
    /// Whether they are in it. An administrator sees the rooms of others as well.
    pub is_in: bool,
    pub since: Since,
    /// Whether they may add anything. A Host without a seat in the room only reads, if that.
    pub may_write: bool,
}

impl RoomAccess {
    pub fn require_write(&self) -> Result<(), ApiError> {
        if self.may_write {
            return Ok(());
        }
        Err(ApiError::forbidden(
            "agent_seat_required",
            "this takes an agent of the Host that sits in the room",
        ))
    }
}

pub fn not_found() -> ApiError {
    ApiError::not_found("room_not_found", "room not found")
}

pub fn forbidden() -> ApiError {
    ApiError::forbidden("room_forbidden", "caller does not have access to this room")
}

struct Room {
    kind: String,
    group: Option<String>,
    max_hops: i64,
    stopped: bool,
    /// Whether the caller is among its members, and there as a guest.
    member: Option<bool>,
}

fn load(conn: &Connection, who: &Principal, room_id: &str) -> Result<Room, ApiError> {
    conn.prepare_cached(
        "SELECT r.kind, r.group_slug, r.max_hops, r.stopped, m.is_guest
         FROM rooms r LEFT JOIN room_members m ON m.room_id = r.id AND m.user_id = ?2
         WHERE r.id = ?1",
    )?
    .query_row([room_id, &who.user_id], |row| {
        Ok(Room {
            kind: row.get(0)?,
            group: row.get(1)?,
            max_hops: row.get(2)?,
            stopped: row.get(3)?,
            member: row.get(4)?,
        })
    })
    .optional()?
    .ok_or_else(not_found)
}

/// Lets the caller into the room, or says why not. There is one rule for each kind of room, so
/// that what lets somebody into the one cannot let them into the other.
pub fn room_access(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
) -> Result<RoomAccess, ApiError> {
    let room = load(conn, who, room_id)?;
    let (kind, is_in, (since, may_write)) = match room.kind.as_str() {
        "dm" => {
            let member = room.member.is_some();
            (Kind::Dm, true, direct(conn, who, room_id, member)?)
        }
        "group" => (Kind::Group, group(who, &room)?, (Since::START, true)),
        _ => return Err(forbidden()),
    };
    Ok(RoomAccess {
        kind,
        max_hops: room.max_hops,
        stopped: room.stopped,
        is_guest: who.is_external_guest() || room.member == Some(true),
        is_in,
        since,
        may_write,
    })
}

/// The members of a room, those of its group, and the administrators. The answer is whether they
/// are in it, and do not only see it as an administrator.
fn group(who: &Principal, room: &Room) -> Result<bool, ApiError> {
    if room.member.is_some() {
        return Ok(true);
    }
    if who.is_external_guest() {
        return Err(ApiError::forbidden(
            "room_forbidden",
            "external guest is not assigned to this room",
        ));
    }
    let of_group = room
        .group
        .as_deref()
        .is_some_and(|slug| who.is_member_of(slug));
    if of_group || who.is_org_admin() {
        return Ok(of_group);
    }
    Err(forbidden())
}

/// The two people, in apps of theirs, and the agents that one of them let in, into this room or
/// into all of theirs. Nobody else: no administrator, no group, and no Host for being its owner's.
/// The answer is from when on they see it, and whether they may add anything.
fn direct(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
    member: bool,
) -> Result<(Since, bool), ApiError> {
    if !member || who.is_runner {
        return Err(forbidden());
    }
    if let Some(host) = &who.host_id {
        // The agents of a Host cannot be told apart by its token. It sees what the one of them
        // sees that was let in first, unless it says for which of them it asks.
        let (seq, ms): (Option<i64>, Option<i64>) = conn
            .prepare_cached(
                "SELECT min(from_seq), min(from_ms) FROM room_agents
                 WHERE room_id = ?1 AND host_id = ?2 AND owner_user_id = ?3 AND state = 'active'
                   AND agent_name = coalesce(?4, agent_name)",
            )?
            .query_row(params![room_id, host, who.user_id, who.agent], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let seat = seq.zip(ms).map(|(seq, ms)| Since { seq, ms });
        // A room from before there were pairs is in no list that says to the others who reads it.
        let open = match peer(conn, room_id, &who.user_id)? {
            Some(_) => settings::host_reads_from(conn, who)?,
            None => None,
        };
        let open = open.map(|ms| Since { seq: 0, ms });
        // Whichever shows more of it.
        let since = seat.into_iter().chain(open);
        let since = since.min_by_key(|since| (since.ms, since.seq));
        return Ok((since.ok_or_else(forbidden)?, seat.is_some()));
    }
    match (who.device_kind, who.private_from_ms) {
        (DeviceKind::App, Some(ms)) => Ok((Since { seq: 0, ms }, true)),
        (DeviceKind::App, None) => Err(device_not_approved()),
        (DeviceKind::Unknown, _) => Err(app_update_required()),
        (DeviceKind::Host, _) => Err(forbidden()),
    }
}

pub fn dm_required() -> ApiError {
    ApiError::bad_request("dm_required", "this is for direct messages")
}

/// Lets one of the two people into their direct message, in an app of theirs.
pub fn person_in(
    conn: &Connection,
    who: Principal,
    room_id: &str,
) -> Result<(Principal, RoomAccess), ApiError> {
    let access = room_access(conn, &who, room_id)?;
    if access.kind != Kind::Dm {
        return Err(dm_required());
    }
    Ok((Session::require_person(who)?, access))
}

/// As [`room_access`], for whoever only wants to know whether. `None` for a caller who is refused,
/// and for a room that is not there.
pub fn entered(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
) -> Result<Option<RoomAccess>, ApiError> {
    match room_access(conn, who, room_id) {
        Ok(access) => Ok(Some(access)),
        Err(err) if matches!(err.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => Ok(None),
        Err(err) => Err(err),
    }
}

/// What this room is called, if it is one of this organization.
pub fn name_of(conn: &Connection, room_id: &str) -> Result<Option<String>, ApiError> {
    let mut stmt = conn.prepare_cached("SELECT name FROM rooms WHERE id = ?1")?;
    Ok(stmt.query_row([room_id], |row| row.get(0)).optional()?)
}

/// What kind of room this is, if it is one of this organization.
pub fn kind_of(conn: &Connection, room_id: &str) -> Result<Option<Kind>, ApiError> {
    let kind: Option<String> = conn
        .prepare_cached("SELECT kind FROM rooms WHERE id = ?1")?
        .query_row([room_id], |row| row.get(0))
        .optional()?;
    Ok(match kind.as_deref() {
        Some("group") => Some(Kind::Group),
        // One that this server does not know is as closed as the closest that it does.
        Some(_) => Some(Kind::Dm),
        None => None,
    })
}

/// The other person of a direct message.
#[derive(Debug, Clone)]
pub struct Peer {
    pub user_id: String,
    /// Whether they are still there to read it.
    pub present: bool,
}

/// Who a direct message is with. `None` where it is not one between two people, which only one
/// from before there were pairs can be.
pub fn peer(conn: &Connection, room_id: &str, user_id: &str) -> Result<Option<Peer>, ApiError> {
    let found = conn
        .prepare_cached(
            "SELECT other.id, EXISTS (SELECT 1 FROM room_members m
                                      WHERE m.room_id = p.room_id AND m.user_id = other.id)
             FROM dm_pairs p
             JOIN users other ON other.id = CASE ?2 WHEN p.user_a THEN p.user_b ELSE p.user_a END
             WHERE p.room_id = ?1 AND ?2 IN (p.user_a, p.user_b)",
        )?
        .query_row([room_id, user_id], |row| {
            Ok(Peer {
                user_id: row.get(0)?,
                present: row.get(1)?,
            })
        })
        .optional()?;
    Ok(found)
}

/// Refuses to add to a direct message that nobody else is there to read. What is in it stays.
pub fn require_open(conn: &Connection, room_id: &str, user_id: &str) -> Result<Peer, ApiError> {
    let peer = peer(conn, room_id, user_id)?.ok_or_else(|| {
        ApiError::conflict(
            "room_read_only",
            "this room is from before direct messages were between two people",
        )
    })?;
    if !peer.present {
        return Err(ApiError::conflict(
            "peer_inactive",
            "the other person has left the organization",
        ));
    }
    Ok(peer)
}

/// The number of the last message of a room.
pub fn last_seq(conn: &Connection, room_id: &str) -> Result<i64, ApiError> {
    let seq = conn
        .prepare_cached("SELECT coalesce(max(seq), 0) FROM room_messages WHERE room_id = ?1")?
        .query_row([room_id], |row| row.get(0))?;
    Ok(seq)
}

/// How often agents answer each other in a room before a person has to say something, where nobody
/// chose another number for it. Without any, two of them could go on for ever.
pub const MAX_HOPS: i64 = 20;

/// The one room of two people, and whether it was made just now. The writer is reserved, so of two
/// who ask at once the second finds the room of the first.
pub fn open_dm(conn: &Connection, by: &str, with: &str) -> Result<(String, bool), ApiError> {
    let (a, b) = if by < with { (by, with) } else { (with, by) };
    let found: Option<String> = conn
        .prepare_cached("SELECT room_id FROM dm_pairs WHERE user_a = ?1 AND user_b = ?2")?
        .query_row([a, b], |row| row.get(0))
        .optional()?;
    if let Some(room_id) = found {
        return Ok((room_id, false));
    }
    let room_id = format!("room_{}", uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO rooms (id, name, kind, group_slug, max_hops, stopped, created_by, created_at)
         VALUES (?1, 'Direct message', 'dm', NULL, ?4, 0, ?2, ?3)",
        params![room_id, by, now_ms(), MAX_HOPS],
    )?;
    conn.execute(
        "INSERT INTO dm_pairs (user_a, user_b, room_id) VALUES (?1, ?2, ?3)",
        [a, b, &room_id],
    )?;
    for user in [a, b] {
        conn.execute(
            "INSERT INTO room_members (room_id, user_id, is_guest) VALUES (?1, ?2, 0)",
            [&room_id, user],
        )?;
    }
    Ok((room_id, true))
}

/// Ends what agents ask for in conversations that the other person has left. Nobody can let them in
/// any more. The database does that when somebody leaves, and did not always do it.
pub(crate) fn end_requests(conn: &Connection) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE room_agents SET state = 'removed', removed_at = ?1
         WHERE state = 'requested' AND room_id IN (
             SELECT p.room_id FROM dm_pairs p WHERE 2 > (
                 SELECT count(*) FROM room_members m
                 WHERE m.room_id = p.room_id AND m.user_id IN (p.user_a, p.user_b)))",
        [now_ms()],
    )?;
    Ok(())
}

const PAIRED: &str = "dm_pairs_made";
const HOPS_RAISED: &str = "room_hops_raised";
const GROUPS_READ: &str = "groups_read_so_far";

/// Takes over the direct rooms from before there were pairs. The newest between two members is
/// theirs. Any other keeps the people it has and takes no new ones, for to turn it into another
/// kind of room would open it to more.
pub(crate) fn migrate(conn: &Connection) -> Result<(), ApiError> {
    conn.execute_batch(include_str!("rooms.sql"))?;
    add_columns(
        conn,
        &[
            // What a line in a direct message says beside whom it is about.
            "ALTER TABLE dm_notices ADD COLUMN said_json TEXT",
            // When the agent was let in. NULL: not yet, or before this was written down.
            "ALTER TABLE room_agents ADD COLUMN joined_at INTEGER",
            // Since when the agent is on its way to the Host that has its place now. NULL: it is there.
            "ALTER TABLE room_agents ADD COLUMN moving_since INTEGER",
            // The seat that the agent asked for when this one ended by its going on elsewhere.
            "ALTER TABLE room_agents ADD COLUMN moved_to TEXT",
            // 1: an artifact has shown it, now or once. NULL: it was sent before this was written
            // down.
            "ALTER TABLE room_media ADD COLUMN shown INTEGER",
            // The member's own tags on this room, a list of names.
            "ALTER TABLE room_prefs ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
            // What they want to hear of a room that is no direct message. NULL: they never said.
            "ALTER TABLE room_prefs ADD COLUMN hears TEXT",
        ],
    )?;
    // What somebody set for a room ends with their membership, a yes to being recorded too.
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS rooms_of_person_away AFTER UPDATE OF active, role ON users
         WHEN NEW.active = 0 OR (NEW.role = 'external_guest' AND OLD.role != 'external_guest')
         BEGIN UPDATE room_prefs SET muted_until = NULL, notify = 'all', hears = NULL,
             calls = 'ring', transcribe = 'default', transcribe_text_version = NULL,
             transcribe_locality = NULL, tags_json = '[]' WHERE user_id = NEW.id; END;",
    )?;
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS room_media_shown AFTER INSERT ON artifact_room_media
         BEGIN UPDATE room_media SET shown = 1 WHERE id = NEW.media_id; END;",
    )?;
    if get_meta_conn(conn, PAIRED)?.is_none() {
        conn.execute_batch(
            "UPDATE rooms SET group_slug = NULL WHERE kind = 'dm' AND group_slug IS NOT NULL;
             INSERT INTO dm_pairs (user_a, user_b, room_id)
             SELECT a, b, id FROM (
                 SELECT id, a, b,
                        row_number() OVER (PARTITION BY a, b ORDER BY created_at DESC, id DESC) AS n
                 FROM (
                     SELECT r.id, r.created_at, min(m.user_id) AS a, max(m.user_id) AS b
                     FROM rooms r JOIN room_members m ON m.room_id = r.id
                     JOIN users u ON u.id = m.user_id
                     WHERE r.kind = 'dm' GROUP BY r.id
                     HAVING count(*) = 2 AND sum(m.is_guest = 0 AND u.active != 0
                                                 AND u.role != 'external_guest') = 2))
             WHERE n = 1;
             -- What was made in one of them was marked for more readers than were in it. Where
             -- somebody in the room is not among those, it keeps its mark and stays closed to them.
             UPDATE artifacts SET scope = 'room:' || source_room_id
             WHERE scope != 'private' AND source_room_id IN (SELECT id FROM rooms WHERE kind = 'dm')
               AND NOT EXISTS (
                   SELECT 1 FROM room_members m JOIN users u ON u.id = m.user_id
                   WHERE m.room_id = source_room_id AND (u.role = 'external_guest' OR scope != 'org'
                       AND u.role NOT IN ('org_owner', 'org_admin') AND NOT EXISTS (
                           SELECT 1 FROM group_members g JOIN groups s ON s.id = g.group_id
                           WHERE g.user_id = u.id AND scope = 'group:' || s.slug)));",
        )?;
        set_meta_conn(conn, PAIRED, "1")?;
    }
    if get_meta_conn(conn, HOPS_RAISED)?.is_none() {
        // So many had every room that nobody chose a number for. Where somebody chose the same one,
        // that is written down nowhere, and it goes up as well.
        let sql = "UPDATE rooms SET max_hops = ?1 WHERE max_hops = 2";
        conn.execute(sql, [MAX_HOPS])?;
        set_meta_conn(conn, HOPS_RAISED, "1")?;
    }
    conn.execute_batch(include_str!("room_people.sql"))?;
    if get_meta_conn(conn, GROUPS_READ)?.is_none() {
        // Nobody could say until now how far they have read in a group. What is there counts as
        // read, and what comes from now on does not.
        conn.execute_batch(
            "INSERT INTO room_prefs (room_id, user_id, last_read_seq)
             SELECT room_id, user_id,
                    (SELECT coalesce(max(seq), 0) FROM room_messages m WHERE m.room_id = p.room_id)
             FROM room_people p WHERE true ON CONFLICT (room_id, user_id) DO NOTHING",
        )?;
        set_meta_conn(conn, GROUPS_READ, "1")?;
    }
    // Last, for they would refuse what is put right above.
    conn.execute_batch(include_str!("dm_guards.sql"))?;
    Ok(())
}
