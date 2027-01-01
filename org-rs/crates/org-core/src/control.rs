//! A single generation for administrative state, including writes via SCIM and
//! older clients. Metering traffic must not invalidate a configuration plan.
use crate::{get_meta_conn, ApiError};
use axum::http::{header::IF_MATCH, HeaderMap, StatusCode};
use rusqlite::Connection;

pub(crate) fn install(conn: &Connection) -> Result<(), ApiError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS control_generation (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL);
        INSERT OR IGNORE INTO control_generation VALUES(1,0);
        CREATE TABLE IF NOT EXISTS compliance_profile (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), profile_json TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS compliance_attestations (
            setting_key TEXT PRIMARY KEY, clause TEXT NOT NULL, owner TEXT NOT NULL,
            reviewed_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL,
            recorded_by TEXT NOT NULL, recorded_at_ms INTEGER NOT NULL);",
    )?;
    for table in [
        "compliance_profile",
        "compliance_attestations",
        "groups",
        "group_members",
        "invites",
        "routing_policies",
        "usage_budgets",
        "skills",
        "artifact_types",
        "mcp_servers",
        "raw_model_grants",
    ] {
        track_table(conn, table)?;
    }
    // What a member shows of themselves is theirs, and changes when they like. A plan of an
    // administrator does not start over for it.
    conn.execute_batch("DROP TRIGGER IF EXISTS control_users_UPDATE;")?;
    for (name, action) in [
        ("INSERT", "INSERT"),
        ("account", "UPDATE OF email, role, active, external_id"),
        ("DELETE", "DELETE"),
    ] {
        track(conn, "users", name, action)?;
    }
    // Policy settings are stored alongside unrelated operational metadata.
    for (action, row) in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS control_org_policy_{action}
             AFTER {action} ON org_meta WHEN {row}.key='org_policy' BEGIN
             UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;"
        ))?;
    }
    Ok(())
}

fn track_table(conn: &Connection, table: &str) -> Result<(), ApiError> {
    for action in ["INSERT", "UPDATE", "DELETE"] {
        track(conn, table, action, action)?;
    }
    Ok(())
}

fn track(conn: &Connection, table: &str, name: &str, action: &str) -> Result<(), ApiError> {
    conn.execute_batch(&format!(
        "CREATE TRIGGER IF NOT EXISTS control_{table}_{name}
        AFTER {action} ON {table} BEGIN
        UPDATE control_generation SET revision=revision+1 WHERE singleton=1; END;"
    ))?;
    Ok(())
}

/// The broker creates its schema after the base Org database opens.
pub(crate) fn track_catalog(conn: &Connection) -> Result<(), ApiError> {
    track_table(conn, "connector_catalog")
}

pub fn revision(conn: &Connection) -> Result<(i64, String), ApiError> {
    let n: i64 = conn.query_row(
        "SELECT revision FROM control_generation WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    let org = get_meta_conn(conn, "org_id")?.ok_or_else(|| ApiError::internal("missing org id"))?;
    Ok((n, format!("\"{org}-{n}\"")))
}

/// Call after acquiring the SQLite writer and before the first mutation.
pub fn check(conn: &Connection, headers: &HeaderMap) -> Result<(), ApiError> {
    if let Some(tag) = headers.get(IF_MATCH) {
        if headers.get_all(IF_MATCH).iter().count() != 1
            || tag.as_bytes() != revision(conn)?.1.as_bytes()
        {
            return Err(ApiError::new(
                StatusCode::PRECONDITION_FAILED,
                "stale_revision",
                "reload organization configuration",
            ));
        }
    }
    Ok(())
}

pub fn recheck(
    conn: &Connection,
    headers: &HeaderMap,
    principal: &crate::Principal,
) -> Result<(), ApiError> {
    let current = crate::authenticate_token(conn, &crate::auth::bearer_from_headers(headers)?)?;
    if current.user_id != principal.user_id
        || current.role != principal.role
        || current.admin_groups != principal.admin_groups
    {
        return Err(ApiError::forbidden(
            "permissions_changed",
            "reload organization permissions",
        ));
    }
    check(conn, headers)
}
