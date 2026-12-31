//! Whom an artifact is shared with, and how each of them hears that this changed.
use super::{allowed, placed, room_of, Access, Placed};
use crate::events::record_access_changed;
use crate::{ApiError, Role};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};

/// Somebody whom its owner let in by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub user_id: String,
    pub display_name: String,
    pub role: Access,
}

/// By name, as they are listed.
pub fn members(conn: &Connection, artifact_id: &str) -> Result<Vec<Member>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT u.id, u.display_name, g.role FROM artifact_grants g JOIN users u ON u.id = g.user_id
         WHERE g.artifact_id = ?1 ORDER BY u.display_name COLLATE NOCASE, u.id",
    )?;
    let members = stmt.query_map([artifact_id], |row| {
        Ok(Member {
            user_id: row.get(0)?,
            display_name: row.get(1)?,
            role: Access::from_column(&row.get::<_, String>(2)?),
        })
    })?;
    Ok(members.collect::<Result<_, _>>()?)
}

/// Everybody who may do something with an artifact, and what.
pub type Everybody = BTreeMap<String, Access>;

/// Asks for each member, and each machine of the organization, what [`super::access`] would say to
/// them. It is for an artifact that belongs to no room.
pub fn everybody(conn: &Connection, artifact: &Placed<'_>) -> Result<Everybody, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT u.id, u.role, (SELECT json_group_array(g.slug) FROM group_members m
                               JOIN groups g ON g.id = m.group_id WHERE m.user_id = u.id),
                (SELECT role FROM artifact_grants WHERE artifact_id = ?1 AND user_id = u.id)
         FROM users u WHERE u.active != 0
         UNION ALL
         SELECT 'runner:' || id, 'member', groups_json, NULL FROM runners
         WHERE enrolled = 1 AND revoked = 0",
    )?;
    let mut rows = stmt.query([artifact.id])?;
    let mut all = Everybody::new();
    while let Some(row) = rows.next()? {
        let user_id: String = row.get(0)?;
        let Some(role) = Role::from_str_role(&row.get::<_, String>(1)?) else {
            continue;
        };
        let groups: String = row.get(2)?;
        let groups: Vec<String> = serde_json::from_str(&groups).unwrap_or_default();
        let given: Option<String> = row.get(3)?;
        let given = given.map_or(Access::None, |given| Access::from_column(&given));
        let access = allowed(artifact, &user_id, &role, &groups, given);
        if access > Access::None {
            all.insert(user_id, access);
        }
    }
    Ok(all)
}

/// Tells each one for whom it is not as it was, and nobody else.
pub fn tell(
    conn: &Connection,
    org_id: &str,
    artifact_id: &str,
    sharing_revision: i64,
    before: &Everybody,
    after: &Everybody,
) -> Result<(), ApiError> {
    let of = |all: &Everybody, person| all.get(person).copied().unwrap_or(Access::None);
    let people: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    for person in people {
        let access = of(after, person);
        if access != of(before, person) {
            record_access_changed(conn, org_id, artifact_id, sharing_revision, person, access)?;
        }
    }
    Ok(())
}

/// Counts a change to who an artifact is shared with. The answer is its number.
pub fn changed(conn: &Connection, artifact_id: &str) -> Result<i64, ApiError> {
    let revision = conn
        .prepare_cached(
            "UPDATE artifacts SET sharing_revision = sharing_revision + 1 WHERE id = ?1
             RETURNING sharing_revision",
        )?
        .query_row([artifact_id], |row| row.get(0))?;
    Ok(revision)
}

/// Lets somebody read what its owner sends them. `false` where there is nothing to give: they read
/// it already, it is not the sender's, or it belongs to a room.
pub fn send_along(
    conn: &Connection,
    org_id: &str,
    artifact_id: &str,
    sender: &str,
    to: &str,
) -> Result<bool, ApiError> {
    let missing = placed(conn, artifact_id, |artifact| {
        let own = artifact.owner_user_id == sender;
        let in_room = room_of(conn, artifact.scope, artifact.source_room_id)?.is_some();
        Ok(own && !in_room && !everybody(conn, artifact)?.contains_key(to))
    })?;
    if missing != Some(true) {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO artifact_grants (artifact_id, user_id, role) VALUES (?1, ?2, ?3)",
        params![artifact_id, to, Access::View.as_str()],
    )?;
    let revision = changed(conn, artifact_id)?;
    record_access_changed(conn, org_id, artifact_id, revision, to, Access::View)?;
    Ok(true)
}

/// Takes back everything that was shared by name with somebody who leaves, and says so to them, for
/// they may come back. The answer is how many artifacts that were.
pub fn take_back(conn: &Connection, org_id: &str, user_id: &str) -> Result<usize, ApiError> {
    let lost = conn
        .prepare_cached("DELETE FROM artifact_grants WHERE user_id = ?1 RETURNING artifact_id")?
        .query_map([user_id], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    for id in &lost {
        let revision = changed(conn, id)?;
        record_access_changed(conn, org_id, id, revision, user_id, Access::None)?;
    }
    Ok(lost.len())
}
