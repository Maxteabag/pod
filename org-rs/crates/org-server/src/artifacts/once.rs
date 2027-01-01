//! Whoever sends an artifact may give it a name of their own. Where the answer was lost they send it
//! again under the same name, and there is still one of it.
use org_core::{ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension};

const NAME_CHARS: usize = 64;

/// The artifact that the caller sent under this name before. It may have been changed since, or
/// deleted. What a Host sends is its own, and not its owner's.
pub(super) fn sent_before(
    conn: &Connection,
    who: &Principal,
    name: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let Some(name) = name else {
        return Ok(None);
    };
    if !(1..=NAME_CHARS).contains(&name.chars().count()) {
        return Err(ApiError::bad_request(
            "invalid_client_artifact_id",
            "client_artifact_id has 1 to 64 characters",
        ));
    }
    let host = who.host_id.as_deref().unwrap_or_default();
    let known = conn
        .prepare_cached(
            "SELECT artifact_id FROM artifact_keys
             WHERE user_id = ?1 AND host_id = ?2 AND client_artifact_id = ?3",
        )?
        .query_row([&who.user_id, host, name], |row| row.get(0))
        .optional()?;
    Ok(known)
}

/// Notes down what the caller calls this artifact.
pub(super) fn note(
    conn: &Connection,
    who: &Principal,
    name: Option<&str>,
    artifact_id: &str,
) -> Result<(), ApiError> {
    let host = who.host_id.as_deref().unwrap_or_default();
    if let Some(name) = name {
        conn.execute(
            "INSERT INTO artifact_keys (user_id, host_id, client_artifact_id, artifact_id)
             VALUES (?1, ?2, ?3, ?4)",
            params![who.user_id, host, name, artifact_id],
        )?;
    }
    Ok(())
}
