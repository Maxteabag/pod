//! Who may read an artifact, and who may write one.
use crate::rooms::{self, Kind};
use crate::{ApiError, Principal};
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};

/// What it depends on who may read an artifact.
#[derive(Debug, Clone, Copy)]
pub struct Placed<'a> {
    pub id: &'a str,
    pub scope: &'a str,
    pub owner_user_id: &'a str,
    pub source_room_id: Option<&'a str>,
    pub created_at: i64,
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
            if rooms::room_access(conn, who, room)?.kind == Kind::Dm {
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
    if who.can_read_scope(scope) {
        return Ok(());
    }
    Err(ApiError::forbidden("forbidden", refusal))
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
) -> Result<(), ApiError> {
    let access = rooms::room_access(conn, who, room).map_err(|err| match err.status {
        // That the room is not there is not for somebody to know who asked for an artifact.
        StatusCode::NOT_FOUND => rooms::forbidden(),
        _ => err,
    })?;
    if !access.since.admits(None, created_at) {
        return Err(rooms::forbidden());
    }
    Ok(())
}

/// Lets the caller read the artifact, or says why not. The room that it belongs to is asked first,
/// and what is said of the artifact itself can only take away from that.
pub fn check_read(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
) -> Result<(), ApiError> {
    let refused =
        || ApiError::forbidden("forbidden", "caller does not have access to this artifact");
    let room = room_of(conn, artifact.scope, artifact.source_room_id)?;
    if let Some(room) = room {
        seen_in(conn, who, room, artifact.created_at)?;
    }
    let by_scope = match artifact.scope.strip_prefix("room:") {
        Some(named) if room != Some(named) => {
            seen_in(conn, who, named, artifact.created_at)?;
            true
        }
        Some(_) => true,
        None if artifact.scope == "private" => artifact.owner_user_id == who.user_id,
        None => who.can_read_scope(artifact.scope),
    };
    if by_scope {
        return Ok(());
    }
    if room.is_some() {
        return Err(refused());
    }
    // Explicit per-artifact grant (e.g. for external_guest).
    let granted = conn
        .prepare_cached("SELECT 1 FROM artifact_grants WHERE artifact_id = ?1 AND user_id = ?2")?
        .exists(params![artifact.id, who.user_id])?;
    granted.then_some(()).ok_or_else(refused)
}

pub fn may_read(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
) -> Result<bool, ApiError> {
    match check_read(conn, who, artifact) {
        Ok(()) => Ok(true),
        Err(err) if err.status == StatusCode::FORBIDDEN => Ok(false),
        Err(err) => Err(err),
    }
}

/// Lets the caller, who may read it, change it too: whoever may publish to its readers. A private
/// one is its owner's alone, and a grant is for reading.
pub fn authorize_change(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
) -> Result<(), ApiError> {
    if let Some(room) = room_of(conn, artifact.scope, artifact.source_room_id)? {
        if rooms::kind_of(conn, room)? == Some(Kind::Dm) {
            rooms::require_open(conn, room, &who.user_id)?;
        }
        return Ok(());
    }
    let own = artifact.scope == "private" && artifact.owner_user_id == who.user_id;
    if own || who.can_read_scope(artifact.scope) {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "forbidden",
        "caller may read this artifact but not change it",
    ))
}

/// Whether there is such an artifact and the caller may read it.
pub fn is_readable(
    conn: &Connection,
    who: &Principal,
    artifact_id: &str,
) -> Result<bool, ApiError> {
    type Row = (String, String, Option<String>, i64);
    let found: Option<Row> = conn
        .prepare_cached(
            "SELECT scope, owner_user_id, source_room_id, created_at FROM artifacts WHERE id = ?1",
        )?
        .query_row([artifact_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .optional()?;
    let Some((scope, owner, source, created_at)) = found else {
        return Ok(false);
    };
    let placed = Placed {
        id: artifact_id,
        scope: &scope,
        owner_user_id: &owner,
        source_room_id: source.as_deref(),
        created_at,
    };
    may_read(conn, who, &placed)
}
