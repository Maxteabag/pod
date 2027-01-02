//! The Hosts of a member. One that works for them in person may do for its owner what they allow
//! their agents: read their chats, or act in their name. Not every Host that they approved does.
use crate::devices::{self, DeviceKind};
use crate::{now_ms, ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// A Host that is signed in for the member and that nobody shares with them: `t` is its token, `m`
/// its row where the organization runs it, `h` what the member said of it, and `d` the device on
/// which they approved it, whether or not that one is still signed in.
const OWN: &str = "FROM tokens t LEFT JOIN managed_hosts m ON m.id = t.host_id
     LEFT JOIN member_hosts h ON h.host_id = t.host_id AND h.user_id = t.user_id
     LEFT JOIN devices d ON d.id = t.approved_by_device_id AND d.user_id = t.user_id
     WHERE t.kind = 'host' AND t.user_id = ?1 AND t.revoked = 0 AND t.expires_at > ?2
       AND (m.id IS NULL OR (m.disabled = 0 AND m.user_id = t.user_id))";

struct OwnHost {
    id: String,
    name: Option<String>,
    is_managed: bool,
    /// From when on it may read what its owner reads, where it works for them in person.
    serves_from: Option<i64>,
    /// The device on which it was approved, and what that one is called.
    let_in_by: Option<(String, String)>,
}

impl OwnHost {
    const COLUMNS: &str = "t.host_id, coalesce(m.host_name, h.name), m.id IS NOT NULL,
         h.for_owner, h.from_ms, d.kind, d.private_from_ms,
         iif(m.host_token_enc = '', NULL, d.id), d.name";

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let is_managed = row.get(2)?;
        let said: Option<bool> = row.get(3)?;
        // Until they say something else it reads what the device reads on which they approved it.
        // Whoever got in with somebody's code approves a Host too, and that one reads as little.
        let kind: Option<String> = row.get(5)?;
        let kind = DeviceKind::from_column(kind.as_deref().unwrap_or_default());
        let serves_from = match said {
            Some(true) => row.get(4)?,
            Some(false) => None,
            None if is_managed => None,
            None => kind.reads_from(row.get(6)?),
        };
        // That of an app is no approval of the Host.
        let device: Option<String> = row.get(7)?;
        let let_in_by = match device {
            Some(id) => Some((id, row.get(8)?)),
            None => None,
        };
        Ok(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            is_managed,
            serves_from,
            let_in_by,
        })
    }

    fn load(conn: &Connection, user_id: &str, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!(
            "SELECT {} {OWN} AND t.host_id = ?3 ORDER BY t.created_at DESC LIMIT 1",
            Self::COLUMNS
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let found = stmt.query_row(params![user_id, now_ms(), id], Self::from_row);
        Ok(found.optional()?)
    }

    /// What an administrator is told of it.
    fn described(&self) -> Value {
        let let_in_by = self.let_in_by.as_ref();
        json!({
            "host_id": self.id,
            "name": self.name,
            "managed": self.is_managed,
            "let_in_by": let_in_by.map(|(id, name)| json!({ "device_id": id, "name": name })),
        })
    }

    /// Whom it works for is what its member decides, and nobody else is told.
    fn described_to_its_member(&self) -> Value {
        let mut said = self.described();
        said["for_owner"] = json!(self.serves_from.is_some());
        said
    }
}

pub fn not_found() -> ApiError {
    ApiError::not_found("host_not_found", "you have no such Host")
}

/// Whether this Host is the member's own and signed in. That of a group is not: others run it too.
pub fn is_own(conn: &Connection, user_id: &str, host_id: &str) -> Result<bool, ApiError> {
    Ok(OwnHost::load(conn, user_id, host_id)?.is_some())
}

/// Whether the organization runs this Host, so that its administrators can read what it reads.
pub fn is_managed(conn: &Connection, host_id: &str) -> Result<bool, ApiError> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM managed_hosts WHERE id = ?1")?;
    Ok(stmt.exists([host_id])?)
}

/// Whether any token still signs this Host in for the member, whoever runs it.
pub(crate) fn is_signed_in(
    conn: &Connection,
    user_id: &str,
    host_id: &str,
) -> Result<bool, ApiError> {
    let is_in = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM tokens WHERE kind = 'host' AND host_id = ?1
                           AND user_id = ?2 AND revoked = 0 AND expires_at > ?3)",
        )?
        .query_row(params![host_id, user_id, now_ms()], |row| row.get(0))?;
    Ok(is_in)
}

/// From when on this Host may read what its owner reads. `None`: it does not work for its owner in
/// person, or is no Host.
pub fn serves_from(conn: &Connection, host: &Principal) -> Result<Option<i64>, ApiError> {
    let Some(id) = host.host_id.as_ref().filter(|_| !host.is_runner) else {
        return Ok(None);
    };
    Ok(OwnHost::load(conn, &host.user_id, id)?.and_then(|host| host.serves_from))
}

/// This Host of the member's, as they are told of it.
pub fn own(conn: &Connection, user_id: &str, id: &str) -> Result<Value, ApiError> {
    let host = OwnHost::load(conn, user_id, id)?.ok_or_else(not_found)?;
    Ok(host.described_to_its_member())
}

/// This Host as its member is told of it, if it works for them in person.
pub fn serving(conn: &Connection, user_id: &str, id: &str) -> Result<Option<Value>, ApiError> {
    let host = OwnHost::load(conn, user_id, id)?;
    let host = host.filter(|host| host.serves_from.is_some());
    Ok(host.as_ref().map(OwnHost::described_to_its_member))
}

/// Since when one that the organization runs works for this member in person, by what the member
/// said. `None`: none does.
pub(crate) fn managed_since(conn: &Connection, user_id: &str) -> Result<Option<i64>, ApiError> {
    let since = conn
        .prepare_cached(
            "SELECT min(h.said_at) FROM member_hosts h
             JOIN managed_hosts m ON m.id = h.host_id AND m.user_id = h.user_id
             WHERE h.user_id = ?1 AND h.for_owner != 0 AND m.disabled = 0",
        )?
        .query_row([user_id], |row| row.get(0))?;
    Ok(since)
}

/// Whether anything of this member's direct messages is behind a Host that the organization runs
/// for them: an agent of it is in one, or it works for them in person.
pub fn reads_chats(conn: &Connection, user_id: &str, host_id: &str) -> Result<bool, ApiError> {
    let reads = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM room_agents
                            WHERE host_id = ?1 AND owner_user_id = ?2 AND state = 'active')
                 OR EXISTS (SELECT 1 FROM member_hosts h
                            JOIN managed_hosts m ON m.id = h.host_id AND m.user_id = h.user_id
                            WHERE h.host_id = ?1 AND h.user_id = ?2 AND h.for_owner != 0)",
        )?
        .query_row([host_id, user_id], |row| row.get(0))?;
    Ok(reads)
}

/// Whether a Host that the organization runs is this member's alone. Whoever uses it gets at what
/// its agents read, and hears what becomes of what they ask for. Of one that several people share no
/// agent is in a direct message, unless it was this member's before.
pub fn is_private(conn: &Connection, user_id: &str, host_id: &str) -> Result<bool, ApiError> {
    let is_private = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM managed_hosts WHERE id = ?1 AND user_id = ?2)
                 OR EXISTS (SELECT 1 FROM room_agents WHERE host_id = ?1 AND owner_user_id = ?2
                            AND state IN ('active', 'requested'))",
        )?
        .query_row([host_id, user_id], |row| row.get(0))?;
    Ok(is_private)
}

/// Ends what devices that wait were given for such a Host by a version before this one. Where the
/// Host has no key of its own each device got a token, and it was not always noted which. One that
/// may have gone to a device that waits ends too. A key of its own is no token of this server:
/// whoever got that one keeps it, until an administrator registers the Host with another.
pub(crate) fn leave_all_waiting(conn: &Connection) -> Result<(), ApiError> {
    let mut stmt = conn.prepare(
        "SELECT t.token_hash, t.user_id, t.host_id FROM tokens t
         JOIN managed_hosts m ON m.id = t.host_id
         WHERE t.kind = 'host' AND t.revoked = 0 AND EXISTS (
             SELECT 1 FROM devices d WHERE d.user_id = t.user_id AND d.private_from_ms IS NULL
             AND (d.id = t.approved_by_device_id
                  OR (t.approved_by_device_id IS NULL AND m.host_token_enc = ''
                      AND d.created_at <= t.created_at)))",
    )?;
    let given = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    for (token, user, host) in given.collect::<Result<Vec<(String, String, String)>, _>>()? {
        if is_private(conn, &user, &host)? {
            conn.execute(
                "UPDATE tokens SET revoked = 1 WHERE token_hash = ?1",
                [token],
            )?;
        }
    }
    Ok(())
}

/// Those of the member, as they see them.
pub fn list(conn: &Connection, user_id: &str) -> Result<Vec<Value>, ApiError> {
    let hosts = all(conn, user_id)?;
    Ok(hosts.iter().map(OwnHost::described_to_its_member).collect())
}

/// The same, as an administrator sees them.
pub fn list_for_administrator(conn: &Connection, user_id: &str) -> Result<Vec<Value>, ApiError> {
    let hosts = all(conn, user_id)?;
    Ok(hosts.iter().map(OwnHost::described).collect())
}

fn all(conn: &Connection, user_id: &str) -> Result<Vec<OwnHost>, ApiError> {
    let sql = format!(
        "SELECT {} {OWN} GROUP BY t.host_id ORDER BY min(t.created_at), t.host_id",
        OwnHost::COLUMNS
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let hosts = stmt.query_map(params![user_id, now_ms()], OwnHost::from_row)?;
    Ok(hosts.collect::<Result<_, _>>()?)
}

/// Keeps what a Host called itself when its owner approved it.
pub fn came(conn: &Connection, user_id: &str, host_id: &str, name: &str) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO member_hosts (host_id, user_id, name) VALUES (?1, ?2, ?3)",
        params![host_id, user_id, name],
    )?;
    Ok(())
}

/// What the member said of a Host goes when it is signed out.
pub(crate) fn forget(conn: &Connection, host_id: &str) -> Result<(), ApiError> {
    conn.execute("DELETE FROM member_hosts WHERE host_id = ?1", [host_id])?;
    Ok(())
}

/// Signs a Host of the member out.
///
/// A computer that joined by itself is a device too, on which it approved its Host. That one goes
/// along, or the computer could do so again. The answer names it.
pub fn sign_out(
    conn: &Connection,
    user_id: &str,
    host_id: &str,
) -> Result<Option<String>, ApiError> {
    if !is_own(conn, user_id, host_id)? {
        return Err(not_found());
    }
    let computer: Option<String> = conn
        .prepare_cached(
            "SELECT d.id FROM tokens t JOIN devices d ON d.id = t.approved_by_device_id
             WHERE t.kind = 'host' AND t.host_id = ?1 AND t.user_id = ?2 AND t.revoked = 0
               AND d.user_id = ?2 AND d.kind = 'host' AND d.revoked = 0",
        )?
        .query_row([host_id, user_id], |row| row.get(0))
        .optional()?;
    if let Some(computer) = &computer {
        devices::sign_out(conn, user_id, computer)?;
    }
    conn.execute(
        "UPDATE tokens SET revoked = 1
         WHERE kind = 'host' AND host_id = ?1 AND user_id = ?2 AND revoked = 0",
        [host_id, user_id],
    )?;
    forget(conn, host_id)?;
    Ok(computer)
}

/// Says whether this Host works for its owner in person from now on. One that does reads what the
/// app reads on which they say so.
pub fn employ(
    conn: &Connection,
    person: &Principal,
    host_id: &str,
    yes: bool,
) -> Result<Value, ApiError> {
    if !is_own(conn, &person.user_id, host_id)? {
        return Err(not_found());
    }
    conn.execute(
        "INSERT INTO member_hosts (host_id, user_id, for_owner, said_at, from_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (host_id) DO UPDATE SET user_id = excluded.user_id,
             said_at = iif(for_owner IS excluded.for_owner, said_at, excluded.said_at),
             for_owner = excluded.for_owner, from_ms = excluded.from_ms",
        params![
            host_id,
            person.user_id,
            yes,
            now_ms(),
            person.private_from_ms
        ],
    )?;
    let host = OwnHost::load(conn, &person.user_id, host_id)?.ok_or_else(not_found)?;
    Ok(host.described_to_its_member())
}
