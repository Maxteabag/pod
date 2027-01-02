//! All disable paths enter with the writer reserved and authorized. Record
//! changes before the legacy backstop triggers run, so the counts are exact.
use crate::managed_hosts::retire;
use org_core::artifacts::sharing;
use org_core::{get_meta_conn, now_ms, record_audit, ApiError, AppState, Principal, Role};
use rusqlite::Connection;
use serde_json::{json, Value};

/// `who` does it. `None`: the directory that the members come from.
pub(crate) fn disable(
    conn: &Connection,
    state: &AppState,
    who: Option<&Principal>,
    id: &str,
) -> Result<Value, ApiError> {
    let (role, active) = super::account(conn, id)?;
    if role == Role::OrgOwner && active {
        super::require_other_owner(conn, id)?;
    }
    let now = now_ms();
    // A refresh rotation can leave several access tokens on one device.
    // Count the active sign-ins once and expose the separate Host grants.
    let (sessions, host_tokens): (i64, i64) = conn.query_row(
        "SELECT count(DISTINCT CASE WHEN t.kind IN ('access','refresh') AND t.used=0
                 AND t.expires_at>?2 AND d.revoked=0 THEN t.device_id END),
                count(CASE WHEN t.kind='host' THEN 1 END)
           FROM tokens t LEFT JOIN devices d ON d.id=t.device_id AND d.user_id=t.user_id
          WHERE t.user_id=?1 AND t.revoked=0",
        (id, now),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let connectors = pod_oauth::offboard(conn, id)?;
    let devices = conn.execute(
        "UPDATE devices SET revoked=1 WHERE user_id=?1 AND revoked=0",
        [id],
    )?;
    let tokens = conn.execute(
        "UPDATE tokens SET revoked=1, ended_by='administrator' WHERE user_id=?1 AND revoked=0",
        [id],
    )?;
    let approvals = conn.execute(
        "DELETE FROM device_auth_sessions WHERE approved_by_user_id=?1",
        [id],
    )?;
    let invites = conn.execute(
        "UPDATE invites SET revoked=1 WHERE used=0 AND revoked=0 AND expires_at>?2
         AND (created_by=?1 OR target_user_id=?1 OR email=(SELECT email FROM users WHERE id=?1) COLLATE NOCASE)",
        (id, now),
    )?;
    let grants = conn.execute("DELETE FROM raw_model_grants WHERE user_id=?1", [id])?;
    let groups = conn.execute("DELETE FROM group_members WHERE user_id=?1", [id])?;
    let rooms = conn.execute("DELETE FROM room_members WHERE user_id=?1", [id])?;
    let artifacts = sharing::take_back(conn, &state.org_id, id)?;
    let mcp = conn.execute(
        "UPDATE mcp_approvals SET status='expired' WHERE status IN ('pending','approved')
         AND (requested_by_user_id=?1 OR resolved_by_user_id=?1)",
        [id],
    )?;
    let issuer = match who {
        Some(_) => None,
        None => get_meta_conn(conn, "scim_issuer")?,
    };
    let scim = conn.execute(
        "DELETE FROM org_meta WHERE key='scim_token_hash'
         AND (SELECT value FROM org_meta WHERE key='scim_issuer')=?1",
        [id],
    )?;
    let (hosts, pending) = retire::suspend(conn, state, id)?;
    conn.execute("UPDATE users SET active=0 WHERE id=?1", [id])?;
    let counts = json!({
        "devices":devices,"sessions":sessions,"tokens":tokens,"host_tokens":host_tokens,
        "device_approvals":approvals,"connectors":connectors,
        "invites":invites,"raw_grants":grants,"hosts":hosts,"pending_hosts":pending,
        "groups":groups,"rooms":rooms,"artifact_grants":artifacts,
        "mcp_approvals":mcp,"scim_tokens":scim,
    });
    let actor = who.map_or("scim", |who| who.user_id.as_str());
    let mut evidence = json!({"actor":actor,"target":id,"counts":counts,"was_active":active});
    if let Some(issuer) = issuer {
        evidence["scim_issuer"] = json!(issuer);
    }
    if let Some(who) = who {
        evidence = who.noting(evidence);
    }
    record_audit(
        conn,
        Some(actor),
        if active {
            "user_offboarded"
        } else {
            "user_offboard_retry"
        },
        id,
        "success",
        &evidence,
    )?;
    Ok(counts)
}
