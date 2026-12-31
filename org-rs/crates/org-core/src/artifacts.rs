//! Who may read an artifact, and who may write one.
use crate::{ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension};

/// Whether the caller may publish to the readers that the scope names.
pub fn authorize_publish(principal: &Principal, scope: &str) -> Result<(), ApiError> {
    let invalid = |message| Err(ApiError::bad_request("invalid_scope", message));
    let refusal = match (scope, scope.strip_prefix("group:")) {
        ("private", _) => return Ok(()),
        ("org", _) => "external guests cannot publish org-scoped artifacts",
        (_, Some("")) => return invalid("group scope requires a slug"),
        (_, Some(_)) => "caller is not a member of the target group",
        (_, None) => return invalid("scope must be private, org, or group:<slug>"),
    };
    if principal.can_read_scope(scope) {
        return Ok(());
    }
    Err(ApiError::forbidden("forbidden", refusal))
}

/// Whoever may publish to its readers may change it. A private one is its owner's alone, and a
/// grant is for reading.
pub fn may_change(principal: &Principal, scope: &str, owner_user_id: &str) -> bool {
    if scope == "private" {
        owner_user_id == principal.user_id
    } else {
        principal.can_read_scope(scope)
    }
}

pub fn may_read(
    conn: &Connection,
    principal: &Principal,
    artifact_id: &str,
    scope: &str,
    owner_user_id: &str,
) -> Result<bool, ApiError> {
    if may_change(principal, scope, owner_user_id) {
        return Ok(true);
    }
    // Explicit per-artifact grant (e.g. for external_guest).
    let granted = conn
        .prepare_cached("SELECT 1 FROM artifact_grants WHERE artifact_id = ?1 AND user_id = ?2")?
        .exists(params![artifact_id, principal.user_id])?;
    Ok(granted)
}

/// Whether there is such an artifact and the caller may read it.
pub fn is_readable(
    conn: &Connection,
    principal: &Principal,
    artifact_id: &str,
) -> Result<bool, ApiError> {
    let found: Option<(String, String)> = conn
        .prepare_cached("SELECT scope, owner_user_id FROM artifacts WHERE id = ?1")?
        .query_row([artifact_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    match found {
        Some((scope, owner)) => may_read(conn, principal, artifact_id, &scope, &owner),
        None => Ok(false),
    }
}
