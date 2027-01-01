//! What somebody may do with an artifact. To read one, to change it, to find it in a list, to open
//! its files and to hear that it changed all come down to the answer of [`access`].
use crate::rooms::{self, Kind, RoomAccess};
use crate::{ApiError, Principal, Role};
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};

pub mod sharing;

/// The kind of an artifact that the server itself wrote, of what was said in a call.
pub const TRANSCRIPT: &str = "call_transcript";

/// From the least on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    None,
    /// Reads it, and what it was before.
    View,
    /// Changes it too, and brings back what it was.
    Edit,
    /// Decides who else may, and deletes it.
    Own,
}

impl Access {
    /// As it is stored. A word that this server does not know lets nobody do more than read.
    pub fn from_column(role: &str) -> Self {
        match role {
            "edit" => Self::Edit,
            _ => Self::View,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::View => "view",
            Self::Edit => "edit",
            Self::Own => "owner",
        }
    }
}

/// What it depends on who may do what with an artifact, beside the members it is shared with.
#[derive(Debug, Clone, Copy)]
pub struct Placed<'a> {
    pub id: &'a str,
    pub scope: &'a str,
    /// What everybody in the scope may do.
    pub scope_role: Access,
    pub owner_user_id: &'a str,
    pub source_room_id: Option<&'a str>,
    pub created_at: i64,
}

pub fn not_found() -> ApiError {
    ApiError::not_found("artifact_not_found", "artifact not found")
}

fn no_access() -> ApiError {
    ApiError::forbidden("forbidden", "caller does not have access to this artifact")
}

pub fn dm_scope_required() -> ApiError {
    ApiError::bad_request(
        "dm_scope_required",
        "what is made in a direct message has the scope of that room",
    )
}

/// Refuses to take something out of its room.
pub fn dm_scope_fixed() -> ApiError {
    ApiError::bad_request(
        "dm_scope_fixed",
        "this belongs to its room; publish a new artifact to show it to others",
    )
}

/// Whether the caller may publish to the readers that the scope names.
pub fn authorize_publish(conn: &Connection, who: &Principal, scope: &str) -> Result<(), ApiError> {
    let invalid = |message| Err(ApiError::bad_request("invalid_scope", message));
    let refusal = match scope.split_once(':').unwrap_or((scope, "")) {
        ("room", "") => return invalid("room scope requires the ID of the room"),
        ("room", room) => {
            let access = rooms::room_access(conn, who, room)?;
            access.require_write()?;
            if access.kind == Kind::Dm {
                rooms::require_open(conn, room, &who.user_id)?;
            }
            return Ok(());
        }
        ("group", "") => return invalid("group scope requires a slug"),
        ("group", _) => "caller is not a member of the target group",
        _ if scope == "private" => return Ok(()),
        _ if scope == "org" => "external guests cannot publish org-scoped artifacts",
        _ => return invalid("scope must be private, org, group:<slug> or room:<id>"),
    };
    if !who.can_read_scope(scope) {
        return Err(ApiError::forbidden("forbidden", refusal));
    }
    // An administrator may name any group, and so also one that is not there.
    if let Some(slug) = scope.strip_prefix("group:") {
        let exists = conn
            .prepare_cached("SELECT 1 FROM groups WHERE slug = ?1")?
            .exists([slug])?;
        if !exists {
            return Err(ApiError::not_found("group_not_found", "group not found"));
        }
    }
    Ok(())
}

/// The room that a new artifact comes from, once it is one that the caller may enter and goes with
/// the scope. A room that is not of this organization says no more than where it came from.
pub fn source_of(
    conn: &Connection,
    who: &Principal,
    scope: &str,
    named: Option<String>,
) -> Result<Option<String>, ApiError> {
    let kind = match &named {
        Some(room) => rooms::kind_of(conn, room)?,
        None => None,
    };
    if let (Some(room), Some(_)) = (&named, kind) {
        rooms::room_access(conn, who, room)?;
    }
    match (scope.strip_prefix("room:"), named) {
        (Some(room), None) => Ok(Some(room.to_string())),
        (Some(room), Some(source)) if room != source => Err(dm_scope_required()),
        (None, Some(_)) if kind == Some(Kind::Dm) => Err(dm_scope_required()),
        (_, source) => Ok(source),
    }
}

/// The room that an artifact is not seen outside of: the direct message that it was made in,
/// whatever its scope says, or else the room that its scope names.
pub fn room_of<'a>(
    conn: &Connection,
    scope: &'a str,
    source_room_id: Option<&'a str>,
) -> Result<Option<&'a str>, ApiError> {
    if let Some(source) = source_room_id {
        if rooms::kind_of(conn, source)? == Some(Kind::Dm) {
            return Ok(Some(source));
        }
    }
    Ok(scope.strip_prefix("room:"))
}

/// Whether the caller sees what was made in this room at this time.
fn seen_in(
    conn: &Connection,
    who: &Principal,
    room: &str,
    created_at: i64,
) -> Result<RoomAccess, ApiError> {
    let access = rooms::room_access(conn, who, room).map_err(|err| match err.status {
        // That the room is not there is not for somebody to know who asked for an artifact.
        StatusCode::NOT_FOUND => rooms::forbidden(),
        _ => err,
    })?;
    if !access.since.admits(None, created_at) {
        return Err(rooms::forbidden());
    }
    Ok(access)
}

/// Whether a scope outside of the rooms names somebody with this role in these groups. A guest is
/// in none.
pub fn reads_scope(role: &Role, groups: &[String], scope: &str) -> bool {
    if *role == Role::ExternalGuest {
        return false;
    }
    let is_admin = matches!(role, Role::OrgOwner | Role::OrgAdmin);
    match scope.strip_prefix("group:") {
        Some(slug) => !slug.is_empty() && (is_admin || groups.iter().any(|group| group == slug)),
        None => scope == "org",
    }
}

/// What an artifact that belongs to no room lets somebody do: the most of what its scope and its
/// owner gave them. A guest only ever reads. What the organization has among itself is closed to
/// them, also where they made it before they became one.
fn allowed(
    artifact: &Placed<'_>,
    user_id: &str,
    role: &Role,
    groups: &[String],
    given: Access,
) -> Access {
    let is_guest = *role == Role::ExternalGuest;
    if artifact.owner_user_id == user_id && (!is_guest || artifact.scope == "private") {
        return Access::Own;
    }
    let by_scope = match reads_scope(role, groups, artifact.scope) {
        true => artifact.scope_role,
        false => Access::None,
    };
    match by_scope.max(given) {
        Access::Edit if is_guest => Access::View,
        access => access,
    }
}

/// What the owner of an artifact gave this member by name.
fn given(conn: &Connection, artifact_id: &str, user_id: &str) -> Result<Access, ApiError> {
    let role: Option<String> = conn
        .prepare_cached("SELECT role FROM artifact_grants WHERE artifact_id = ?1 AND user_id = ?2")?
        .query_row([artifact_id, user_id], |row| row.get(0))
        .optional()?;
    Ok(role.map_or(Access::None, |role| Access::from_column(&role)))
}

/// What the caller may do with the artifact, or why they may not even read it.
///
/// Where it belongs to a room the room is asked first, and what is said of the artifact itself can
/// only take away from that: whoever is in the room reads and changes it, and a guest there reads.
pub fn access(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
) -> Result<Access, ApiError> {
    let Some(room) = room_of(conn, artifact.scope, artifact.source_room_id)? else {
        let given = given(conn, artifact.id, &who.user_id)?;
        return match allowed(artifact, &who.user_id, &who.role, &who.groups, given) {
            Access::None => Err(no_access()),
            access => Ok(access),
        };
    };
    let inside = seen_in(conn, who, room, artifact.created_at)?;
    let own = artifact.owner_user_id == who.user_id;
    match artifact.scope.strip_prefix("room:") {
        Some(named) if named != room => {
            seen_in(conn, who, named, artifact.created_at)?;
        }
        Some(_) => {}
        // One from before what is made in a direct message had the scope of it.
        None if own || who.can_read_scope(artifact.scope) => {}
        None => return Err(no_access()),
    }
    Ok(if !inside.may_write {
        Access::View
    } else if own {
        Access::Own
    } else if who.is_external_guest() {
        Access::View
    } else {
        Access::Edit
    })
}

/// As [`access`], for whoever only wants to know whether.
pub fn seen(conn: &Connection, who: &Principal, artifact: &Placed<'_>) -> Result<Access, ApiError> {
    match access(conn, who, artifact) {
        Err(err) if err.status == StatusCode::FORBIDDEN => Ok(Access::None),
        access => access,
    }
}

/// Lets the caller, who has this access to it, change the artifact.
pub fn authorize_change(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
    access: Access,
) -> Result<(), ApiError> {
    if access < Access::Edit {
        return Err(ApiError::forbidden(
            "forbidden",
            "caller may read this artifact but not change it",
        ));
    }
    if let Some(room) = room_of(conn, artifact.scope, artifact.source_room_id)? {
        if rooms::kind_of(conn, room)? == Some(Kind::Dm) {
            rooms::require_open(conn, room, &who.user_id)?;
        }
    }
    Ok(())
}

/// Asks something about an artifact of which only the ID is known. `None`: there is none.
pub fn placed<T>(
    conn: &Connection,
    id: &str,
    ask: impl FnOnce(&Placed<'_>) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    type Found = (String, String, String, Option<String>, i64);
    let found: Option<Found> = conn
        .prepare_cached(
            "SELECT scope, scope_role, owner_user_id, source_room_id, created_at FROM artifacts
             WHERE id = ?1",
        )?
        .query_row([id], |row| row.try_into())
        .optional()?;
    let Some((scope, scope_role, owner, source, created_at)) = found else {
        return Ok(None);
    };
    ask(&Placed {
        id,
        scope: &scope,
        scope_role: Access::from_column(&scope_role),
        owner_user_id: &owner,
        source_room_id: source.as_deref(),
        created_at,
    })
    .map(Some)
}

/// Whether there is such an artifact and the caller may read it.
pub fn is_readable(
    conn: &Connection,
    who: &Principal,
    artifact_id: &str,
) -> Result<bool, ApiError> {
    let access = placed(conn, artifact_id, |artifact| seen(conn, who, artifact))?;
    Ok(access.is_some_and(|access| access > Access::None))
}

/// Whether whoever owns it cannot see to it any more: they have left, or are a guest now to whom
/// it is closed.
pub fn is_left_behind(conn: &Connection, artifact: &Placed<'_>) -> Result<bool, ApiError> {
    let is_there = conn
        .prepare_cached(
            "SELECT 1 FROM users WHERE id = ?1 AND active != 0
                AND (?2 = 'private' OR role != 'external_guest')
             UNION ALL
             SELECT 1 FROM runners WHERE 'runner:' || id = ?1 AND enrolled = 1 AND revoked = 0",
        )?
        .exists(params![artifact.owner_user_id, artifact.scope])?;
    Ok(!is_there)
}

#[cfg(test)]
mod tests;
