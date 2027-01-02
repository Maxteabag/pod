use crate::audit::record_audit;
use crate::auth::{RUNNER_ENROLLMENT_TTL_MS, UNKNOWN_DEVICE};
use crate::error::ApiError;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS org_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    external_id TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS groups (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    data_classification TEXT NOT NULL DEFAULT 'internal',
    policy_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS group_members (
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    is_group_admin INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, user_id)
);

-- A grant expires with the membership. Rejoining does not restore it.
CREATE TABLE IF NOT EXISTS raw_model_grants (
    group_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    PRIMARY KEY (group_id, user_id),
    FOREIGN KEY (group_id, user_id) REFERENCES group_members(group_id, user_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS raw_grants_by_user ON raw_model_grants(user_id);
CREATE TRIGGER IF NOT EXISTS revoke_raw_models_on_disable
AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    DELETE FROM raw_model_grants WHERE user_id = NEW.id;
END;

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    public_key TEXT,
    revoked INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tokens (
    token_hash TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
    host_id TEXT,
    revoked INTEGER NOT NULL DEFAULT 0,
    used INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS invites (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    groups_json TEXT NOT NULL DEFAULT '[]',
    room_ids_json TEXT NOT NULL DEFAULT '[]',
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    created_by TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS device_auth_sessions (
    device_code TEXT PRIMARY KEY,
    user_code TEXT NOT NULL UNIQUE,
    host_name TEXT NOT NULL,
    host_public_key TEXT,
    mode TEXT NOT NULL,
    status TEXT NOT NULL,
    approved_by_user_id TEXT,
    host_id TEXT,
    host_token TEXT,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS runners (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    groups_json TEXT NOT NULL DEFAULT '[]',
    enrollment_token_hash TEXT NOT NULL UNIQUE,
    enrolled INTEGER NOT NULL DEFAULT 0,
    host_public_key TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS oidc_states (
    state TEXT PRIMARY KEY,
    redirect_uri TEXT NOT NULL,
    code_challenge TEXT NOT NULL,
    code_challenge_method TEXT NOT NULL,
    device_name TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    scope TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    policy TEXT NOT NULL DEFAULT 'approved',
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_by TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(name, version, scope)
);

CREATE TABLE IF NOT EXISTS mcp_servers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    transport TEXT NOT NULL,
    url TEXT,
    command TEXT,
    args_json TEXT NOT NULL DEFAULT '[]',
    scope TEXT NOT NULL,
    policy TEXT NOT NULL,
    auth_mode TEXT NOT NULL DEFAULT 'none',
    enabled INTEGER NOT NULL DEFAULT 1,
    allowed_tools_json TEXT NOT NULL DEFAULT '[]',
    requires_approval_tools_json TEXT NOT NULL DEFAULT '[]',
    upstream_headers_json TEXT NOT NULL DEFAULT '{}',
    created_by TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS managed_hosts (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    user_id TEXT,
    group_slug TEXT,
    host_name TEXT NOT NULL,
    host_url TEXT NOT NULL,
    host_token_enc TEXT NOT NULL DEFAULT '',
    host_mode TEXT NOT NULL DEFAULT 'managed',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS routing_policies (
    scope TEXT PRIMARY KEY,
    policy_json TEXT NOT NULL,
    updated_by TEXT,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mcp_approvals (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    requested_by_user_id TEXT NOT NULL,
    agent_id TEXT,
    status TEXT NOT NULL,
    resolved_by_user_id TEXT,
    resolved_at INTEGER,
    expires_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artifact_types (
    type_id TEXT PRIMARY KEY NOT NULL,
    definition_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    content_type TEXT NOT NULL,
    content TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    scope TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    source_room_id TEXT,
    source_agent TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artifact_grants (
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (artifact_id, user_id)
);

CREATE TABLE IF NOT EXISTS rooms (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    group_slug TEXT,
    max_hops INTEGER NOT NULL DEFAULT 20,
    stopped INTEGER NOT NULL DEFAULT 0,
    created_by TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS room_members (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    is_guest INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (room_id, user_id)
);

CREATE TABLE IF NOT EXISTS room_messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    from_user_id TEXT NOT NULL,
    from_display_name TEXT NOT NULL,
    from_agent TEXT,
    trust_tier TEXT NOT NULL,
    body TEXT NOT NULL,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    reply_to TEXT,
    hop_count INTEGER NOT NULL DEFAULT 0,
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    ts_ms INTEGER NOT NULL,
    org_signature TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS shared_agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    group_slug TEXT NOT NULL,
    mode TEXT NOT NULL,
    summary TEXT NOT NULL,
    skills_json TEXT NOT NULL DEFAULT '[]',
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    transcript_json TEXT NOT NULL DEFAULT '[]',
    redactions_count INTEGER NOT NULL DEFAULT 0,
    redacted_fields_json TEXT NOT NULL DEFAULT '[]',
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_turns (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES shared_agents(id) ON DELETE CASCADE,
    from_user_id TEXT NOT NULL,
    from_display_name TEXT NOT NULL,
    body TEXT NOT NULL,
    attributed_prompt TEXT NOT NULL,
    ts_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_log (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms INTEGER NOT NULL,
    actor_user_id TEXT,
    action TEXT NOT NULL,
    resource TEXT NOT NULL,
    outcome TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    prev_hash TEXT NOT NULL,
    entry_hash TEXT NOT NULL
);
"#;

#[derive(Clone)]
pub struct Db {
    pub(crate) conn: Arc<Mutex<Connection>>,
    /// How many have asked for it so far, and how many of them have had it.
    turns: Arc<[AtomicU64; 2]>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, ApiError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            // What is deleted is overwritten, and not only forgotten.
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;",
        )?;
        prepare(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            turns: Arc::default(),
        })
    }

    pub fn open_in_memory() -> Result<Self, ApiError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        prepare(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            turns: Arc::default(),
        })
    }

    pub fn with_conn<F, T>(&self, f: F) -> Result<T, ApiError>
    where
        F: FnOnce(&Connection) -> Result<T, ApiError>,
    {
        let [asked, had] = &*self.turns;
        asked.fetch_add(1, Ordering::Relaxed);
        let guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        had.fetch_add(1, Ordering::Relaxed);
        f(&guard)
    }

    /// For somebody who has just had it and wants it again, for a long list. Whoever waits for it
    /// by now has it first. The lock does not see to that by itself: it takes a thread that waits
    /// longer to wake up than this one to take it again.
    pub async fn others_first(&self) {
        let [asked, had] = &*self.turns;
        let before = asked.load(Ordering::Relaxed);
        tokio::task::yield_now().await;
        while had.load(Ordering::Relaxed) < before {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Reserve the writer before reading any authorization or lifecycle state.
    /// Other connections to the same database cannot race the checks and audit.
    pub fn write<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        self.with_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let result = f(&tx)?;
            tx.commit()?;
            Ok(result)
        })
    }

    /// Overwrites what is left of deleted words in the log of the database. In the database itself
    /// that happened with the deletion.
    pub fn leave_no_trace(&self) -> Result<(), ApiError> {
        self.with_conn(|conn| {
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
            Ok(())
        })
    }

    pub fn audit(
        &self,
        actor_user_id: Option<&str>,
        action: &str,
        resource: &str,
        outcome: &str,
        metadata: Value,
    ) -> Result<i64, ApiError> {
        self.with_conn(|conn| {
            record_audit(conn, actor_user_id, action, resource, outcome, &metadata)
        })
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, ApiError> {
        self.with_conn(|conn| get_meta_conn(conn, key))
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), ApiError> {
        self.with_conn(|conn| set_meta_conn(conn, key, value))
    }
}

pub fn get_meta_conn(conn: &Connection, key: &str) -> Result<Option<String>, ApiError> {
    let val = conn
        .prepare_cached("SELECT value FROM org_meta WHERE key = ?1")?
        .query_row(params![key], |row| row.get(0))
        .optional()?;
    Ok(val)
}

pub fn set_meta_conn(conn: &Connection, key: &str, value: &str) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO org_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn current_policy_revision_conn(conn: &Connection) -> Result<u64, ApiError> {
    let raw = get_meta_conn(conn, "policy_revision")?.unwrap_or_else(|| "1".to_string());
    Ok(raw.parse::<u64>().unwrap_or(1))
}

pub fn bump_policy_revision_conn(conn: &Connection) -> Result<u64, ApiError> {
    let next = current_policy_revision_conn(conn)? + 1;
    set_meta_conn(conn, "policy_revision", &next.to_string())?;
    Ok(next)
}

fn prepare(conn: &Connection) -> Result<(), ApiError> {
    conn.execute_batch(SCHEMA_SQL)?;
    run_migrations(conn)?;
    conn.execute_batch(include_str!("usage.sql"))?;
    crate::control::install(conn)?;
    crate::group_slug::migrate(conn)
}

pub(crate) fn add_columns(conn: &Connection, alters: &[&str]) -> Result<(), ApiError> {
    for sql in alters {
        match conn.execute(sql, []) {
            Ok(_) => {}
            // The column is there already.
            Err(err) if err.to_string().contains("duplicate column name") => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn run_migrations(conn: &Connection) -> Result<(), ApiError> {
    let alters = [
        "ALTER TABLE mcp_approvals ADD COLUMN expires_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE skills ADD COLUMN description TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE skills ADD COLUMN policy TEXT NOT NULL DEFAULT 'approved'",
        "ALTER TABLE skills ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1",
        "ALTER TABLE skills ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE skills ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE mcp_servers ADD COLUMN description TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE mcp_servers ADD COLUMN auth_mode TEXT NOT NULL DEFAULT 'none'",
        "ALTER TABLE mcp_servers ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1",
        "ALTER TABLE mcp_servers ADD COLUMN allowed_tools_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE mcp_servers ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE runners ADD COLUMN enrollment_expires_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE runners ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE artifacts ADD COLUMN revision INTEGER NOT NULL DEFAULT 1",
        "ALTER TABLE artifacts ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE artifacts ADD COLUMN updated_by TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE artifacts ADD COLUMN media_id TEXT",
        "ALTER TABLE users ADD COLUMN bio TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE users ADD COLUMN avatar_media_id TEXT",
        // 1: the member chose the name, and a directory leaves it alone.
        "ALTER TABLE users ADD COLUMN display_name_own INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE users ADD COLUMN profile_revision INTEGER NOT NULL DEFAULT 1",
        "ALTER TABLE devices ADD COLUMN kind TEXT NOT NULL DEFAULT 'unknown'",
        // From when on it reads direct messages. 0: all of them. NULL: none until approved.
        "ALTER TABLE devices ADD COLUMN private_from_ms INTEGER DEFAULT 0",
        // 1: the identity provider said who holds it.
        "ALTER TABLE devices ADD COLUMN by_login INTEGER NOT NULL DEFAULT 0",
        // The member's own device that let it in, with a code that it showed.
        "ALTER TABLE devices ADD COLUMN let_in_by TEXT",
        // The one on which the member allowed it to read direct messages.
        "ALTER TABLE devices ADD COLUMN approved_by TEXT",
        // The agent that wrote it in the name of its owner.
        "ALTER TABLE room_messages ADD COLUMN written_by_agent TEXT",
        // The refresh token that this one was given for, until something given for that is used.
        "ALTER TABLE tokens ADD COLUMN follows TEXT",
        // Who ended it, where that was not the member: `administrator`.
        "ALTER TABLE tokens ADD COLUMN ended_by TEXT",
    ];
    add_columns(conn, &alters)?;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // A used legacy code is accepted history. A pending legacy code has no
    // durable binding to an existing account, so only allow new-user joins.
    let migrated: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('invites') WHERE name = 'revoked')",
        [],
        |r| r.get(0),
    )?;
    if !migrated {
        tx.execute_batch(
            "ALTER TABLE invites ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE invites ADD COLUMN target_user_id TEXT;
             UPDATE invites SET revoked = 1
             WHERE used = 0 AND expires_at > unixepoch('subsec') * 1000 AND (
                 role = 'org_owner' OR
                 EXISTS (SELECT 1 FROM users WHERE email = invites.email COLLATE NOCASE) OR
                 NOT EXISTS (SELECT 1 FROM users WHERE id = invites.created_by
                             AND active = 1 AND role IN ('org_admin','org_owner'))
             );
             UPDATE devices SET revoked = 1 WHERE user_id IN (SELECT id FROM users WHERE active = 0);
             UPDATE tokens SET revoked = 1 WHERE user_id IN (SELECT id FROM users WHERE active = 0);
             DELETE FROM device_auth_sessions
             WHERE approved_by_user_id IN (SELECT id FROM users WHERE active = 0);",
        )?;
    }
    tx.execute_batch(MEMBERSHIP_INVARIANTS)?;
    // The code of a device sign-in lives for minutes. What it held is not kept over a restart.
    tx.execute(
        "UPDATE device_auth_sessions SET host_token = NULL
         WHERE expires_at <= unixepoch('subsec') * 1000 AND host_token IS NOT NULL",
        [],
    )?;
    // An enrollment token made before they expired is good as long as one made now.
    tx.execute(
        "UPDATE runners SET enrollment_expires_at = created_at + ?1
         WHERE enrollment_expires_at = 0",
        [RUNNER_ENROLLMENT_TTL_MS],
    )?;
    let has_approver: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tokens')
         WHERE name='approved_by_device_id')",
        [],
        |r| r.get(0),
    )?;
    if !has_approver {
        tx.execute_batch("ALTER TABLE tokens ADD COLUMN approved_by_device_id TEXT")?;
        tx.execute(
            "UPDATE tokens SET approved_by_device_id = ?1
             WHERE kind = 'host' AND revoked = 0 AND host_id IN (
                 SELECT resource FROM audit_log
                 WHERE action IN ('auth.device_approve','managed_host.enroll'))",
            [UNKNOWN_DEVICE],
        )?;
    }
    let has_disabled: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('managed_hosts') WHERE name='disabled')",
        [],
        |r| r.get(0),
    )?;
    if !has_disabled {
        tx.execute_batch(
            "ALTER TABLE managed_hosts ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0;
             UPDATE managed_hosts SET disabled=1,host_token_enc=''
             WHERE group_slug IS NULL AND user_id IN (SELECT id FROM users WHERE active=0);",
        )?;
    }
    tx.execute_batch(include_str!("artifacts.sql"))?;
    first_revisions(&tx)?;
    tx.execute_batch(include_str!("lifecycle.sql"))?;
    tx.execute_batch(include_str!("promotion.sql"))?;
    tx.execute_batch(include_str!("front_desk.sql"))?;
    // Of tables that are made only just now, where the database is new.
    add_columns(
        &tx,
        &[
            // When set, only this member hears it.
            "ALTER TABLE org_events ADD COLUMN audience_user_id TEXT",
            // When set, only this Host of theirs does.
            "ALTER TABLE org_events ADD COLUMN audience_host_id TEXT",
            // Who may read a room only from some moment on does not hear what was before.
            "ALTER TABLE org_events ADD COLUMN at_ms INTEGER",
            // What it is taken for, beside the type of its text. NULL: nobody said.
            "ALTER TABLE artifacts ADD COLUMN artifact_kind TEXT",
            // Everything that its maker holds of it and the server does not read.
            "ALTER TABLE artifacts ADD COLUMN payload_json TEXT",
            "ALTER TABLE artifacts ADD COLUMN version_label TEXT",
            "ALTER TABLE artifacts ADD COLUMN updated_by_agent TEXT",
            "ALTER TABLE artifacts ADD COLUMN restored_from INTEGER",
            // Before there was a choice, everybody in the scope could change it.
            "ALTER TABLE artifacts ADD COLUMN scope_role TEXT NOT NULL DEFAULT 'edit'",
            "ALTER TABLE artifacts ADD COLUMN sharing_revision INTEGER NOT NULL DEFAULT 1",
            // Where a copy of something from a direct message is from.
            "ALTER TABLE artifacts ADD COLUMN copied_from_json TEXT",
            "ALTER TABLE artifact_revisions ADD COLUMN artifact_kind TEXT",
            "ALTER TABLE artifact_revisions ADD COLUMN payload_json TEXT",
            "ALTER TABLE artifact_revisions ADD COLUMN version_label TEXT",
            "ALTER TABLE artifact_revisions ADD COLUMN updated_by_agent TEXT",
            "ALTER TABLE artifact_revisions ADD COLUMN restored_from INTEGER",
            "ALTER TABLE artifact_grants ADD COLUMN role TEXT NOT NULL DEFAULT 'view'",
            // 1: an artifact has shown it, now or once.
            "ALTER TABLE media_blobs ADD COLUMN shown INTEGER NOT NULL DEFAULT 0",
            // For devices.private_from_ms of a device that signs in by this issuer.
            "ALTER TABLE login_issuers ADD COLUMN private_from_ms INTEGER DEFAULT 0",
            // 0: something in it looks like a key or a path, and whoever shared it left it there.
            "ALTER TABLE shared_agents ADD COLUMN checked INTEGER NOT NULL DEFAULT 1",
            "ALTER TABLE skill_proposals ADD COLUMN checked INTEGER NOT NULL DEFAULT 1",
        ],
    )?;
    tx.execute_batch(include_str!("artifact_access.sql"))?;
    tx.execute_batch(include_str!("people.sql"))?;
    tx.execute_batch(include_str!("settings.sql"))?;
    renew_push_queue(&tx)?;
    crate::rooms::migrate(&tx)?;
    tx.execute_batch(include_str!("subscriptions.sql"))?;
    tx.execute_batch(include_str!("calls.sql"))?;
    // The agent of the caller that asked an app of theirs to call.
    add_columns(
        &tx,
        &[
            "ALTER TABLE calls ADD COLUMN started_by_agent TEXT",
            // What a phone has names and words sealed with on their way to it. NULL: nothing.
            "ALTER TABLE push_devices ADD COLUMN sealing_key TEXT",
            // Whether whoever sent the file has shown it since. Of what was sent before this was
            // written down, nobody knows, and it goes with the artifact as it always did.
            "ALTER TABLE media_uploads ADD COLUMN shown INTEGER NOT NULL DEFAULT 1",
        ],
    )?;
    crate::hosts::leave_all_waiting(&tx)?;
    crate::rooms::end_requests(&tx)?;
    tx.commit()?;
    Ok(())
}

/// A table keeps the topics that it was made with. What phones are still to be told goes along into
/// the one that has them all.
fn renew_push_queue(conn: &Connection) -> Result<(), ApiError> {
    let is_old: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'push_queue'
                        AND sql NOT LIKE '%''attention''%')",
        [],
        |row| row.get(0),
    )?;
    if is_old {
        conn.execute_batch(
            "DROP INDEX IF EXISTS pushes_by_time;
             ALTER TABLE push_queue RENAME TO push_queue_before;",
        )?;
    }
    conn.execute_batch(include_str!("push.sql"))?;
    if is_old {
        conn.execute_batch(
            "INSERT INTO push_queue (device_id, topic, id, mark, due_ms, tries)
             SELECT device_id, topic, id, mark, due_ms, tries FROM push_queue_before;
             DROP TABLE push_queue_before;",
        )?;
    }
    Ok(())
}

/// An artifact from before there were revisions is at its first, by whoever made it.
fn first_revisions(conn: &Connection) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE artifacts SET updated_at = created_at, updated_by = owner_user_id
         WHERE updated_at = 0",
        [],
    )?;
    conn.execute(
        "INSERT INTO artifact_revisions (artifact_id, revision, title, summary, content_type,
                                         content, media_id, sha256, updated_at, updated_by)
         SELECT id, revision, title, summary, content_type, content, media_id, sha256, updated_at,
                updated_by
         FROM artifacts WHERE id NOT IN (SELECT artifact_id FROM artifact_revisions)",
        [],
    )?;
    Ok(())
}

// Apply the same invariants to console, SCIM and identity-provider writes.
// The API checks first for friendly errors. These guards cover other writers.
const MEMBERSHIP_INVARIANTS: &str = r#"
CREATE INDEX IF NOT EXISTS member_groups_by_user ON group_members(user_id);
CREATE INDEX IF NOT EXISTS pending_invite_email ON invites(email COLLATE NOCASE)
    WHERE used = 0 AND revoked = 0;
CREATE INDEX IF NOT EXISTS tokens_by_follows ON tokens(follows) WHERE follows IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS keep_active_owner_update
BEFORE UPDATE OF role, active ON users
WHEN OLD.role = 'org_owner' AND OLD.active = 1
 AND (NEW.role != 'org_owner' OR NEW.active != 1)
 AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'org_owner' AND active = 1 AND id != OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'last_active_owner');
END;
CREATE TRIGGER IF NOT EXISTS keep_active_owner_delete
BEFORE DELETE ON users
WHEN OLD.role = 'org_owner' AND OLD.active = 1
 AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'org_owner' AND active = 1 AND id != OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'last_active_owner');
END;
CREATE TRIGGER IF NOT EXISTS disable_sessions
AFTER UPDATE OF active ON users WHEN NEW.active = 0
BEGIN
    UPDATE devices SET revoked = 1 WHERE user_id = NEW.id;
    UPDATE tokens SET revoked = 1 WHERE user_id = NEW.id;
    DELETE FROM device_auth_sessions WHERE approved_by_user_id = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS cancel_duplicate_invites
AFTER INSERT ON users
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND email = NEW.email COLLATE NOCASE;
END;
CREATE TRIGGER IF NOT EXISTS cancel_stale_invites
AFTER UPDATE OF email, role, active ON users
WHEN OLD.email != NEW.email OR OLD.role != NEW.role OR OLD.active != NEW.active
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND (created_by = OLD.id OR target_user_id = OLD.id
           OR email = OLD.email COLLATE NOCASE OR email = NEW.email COLLATE NOCASE);
END;
CREATE TRIGGER IF NOT EXISTS cancel_removed_group_invites
AFTER DELETE ON group_members
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND target_user_id = OLD.user_id;
END;
CREATE TRIGGER IF NOT EXISTS cancel_deleted_user_invites
AFTER DELETE ON users
BEGIN
    UPDATE invites SET revoked = 1
    WHERE used = 0 AND revoked = 0 AND expires_at > unixepoch('subsec') * 1000
      AND (created_by = OLD.id OR target_user_id = OLD.id);
END;
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    #[tokio::test]
    async fn whoever_waits_for_the_database_has_it_before_a_long_list_goes_on() {
        let db = Db::open_in_memory().unwrap();
        for _ in 0..50 {
            let has_had_it = Arc::new(AtomicBool::new(false));
            let (at, had) = (db.clone(), has_had_it.clone());
            let other = db.with_conn(|_| {
                let asked = db.turns[0].load(Ordering::Relaxed);
                let other = thread::spawn(move || {
                    at.with_conn(|_| {
                        had.store(true, Ordering::Relaxed);
                        Ok(())
                    })
                });
                while db.turns[0].load(Ordering::Relaxed) == asked {
                    thread::yield_now();
                }
                Ok(other)
            });
            db.others_first().await;
            let had = db.with_conn(|_| Ok(has_had_it.load(Ordering::Relaxed)));
            assert!(had.unwrap());
            other.unwrap().join().unwrap().unwrap();
        }
    }

    #[test]
    fn credentials_from_before_get_an_end() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        conn.execute_batch(
            "INSERT INTO users(id,email,display_name,role,created_at)
                 VALUES ('u','u@example.test','U','member',1);
             INSERT INTO runners(id,name,enrollment_token_hash,created_at)
                 VALUES ('run','R','e',1000);
             INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at) VALUES
                 ('approved','host','u','hst_a',9,1), ('provisioned','host','u','hst_b',9,1);",
        )
        .unwrap();
        record_audit(
            &conn,
            Some("u"),
            "auth.device_approve",
            "hst_a",
            "success",
            &serde_json::json!({}),
        )
        .unwrap();
        for _ in 0..2 {
            run_migrations(&conn).unwrap();
            let expires: i64 = conn
                .query_row("SELECT enrollment_expires_at FROM runners", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(expires, 1000 + RUNNER_ENROLLMENT_TTL_MS);
            let approver = |token: &str| -> Option<String> {
                conn.query_row(
                    "SELECT approved_by_device_id FROM tokens WHERE token_hash = ?1",
                    [token],
                    |r| r.get(0),
                )
                .unwrap()
            };
            assert_eq!(approver("approved").as_deref(), Some(UNKNOWN_DEVICE));
            assert_eq!(approver("provisioned"), None);
        }
    }

    #[test]
    fn artifacts_from_before_get_their_first_revision() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        conn.execute_batch(include_str!("front_desk.sql")).unwrap();
        // As it was then: a front desk lost whatever changed in any way.
        conn.execute_batch(
            "CREATE TRIGGER withdraw_desk_publication AFTER UPDATE ON artifacts
             BEGIN DELETE FROM desk_publications WHERE artifact_id=OLD.id; END;
             INSERT INTO users(id,email,display_name,role,created_at)
                 VALUES ('u','u@example.test','U','member',1);
             INSERT INTO groups(id,slug,name,created_at) VALUES ('g','team','Team',1);
             INSERT INTO group_members(group_id,user_id) VALUES ('g','u');
             INSERT INTO artifacts(id,title,summary,content_type,content,sha256,scope,
                                   owner_user_id,created_at)
                 VALUES ('a','Plan','why','text/markdown','one','hash','group:team','u',5);
             INSERT INTO front_desks(id,group_id,owner_user_id,accepted) VALUES ('d','g','u',1);
             INSERT INTO desk_publications(desk_id,artifact_id,title,content,sha256)
                 VALUES ('d','a','Plan','one','hash');",
        )
        .unwrap();
        let row = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        let published = "SELECT CAST(COUNT(*) AS TEXT) FROM desk_publications";
        for _ in 0..2 {
            run_migrations(&conn).unwrap();
            assert_eq!(
                row("SELECT json_array(revision,updated_at,updated_by,media_id) FROM artifacts"),
                r#"[1,5,"u",null]"#
            );
            assert_eq!(
                row(
                    "SELECT json_group_array(json_array(artifact_id,revision,title,summary,
                         content_type,content,media_id,sha256,updated_at,updated_by))
                     FROM artifact_revisions"
                ),
                r#"[["a",1,"Plan","why","text/markdown","one",null,"hash",5,"u"]]"#
            );
            // Nobody changed what a front desk was given.
            assert_eq!(row(published), "1");
        }
        conn.execute("UPDATE artifacts SET content = 'two'", [])
            .unwrap();
        assert_eq!(row(published), "0");
    }

    #[test]
    fn what_a_phone_was_still_to_be_told_goes_along_when_there_are_more_topics() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        run_migrations(&conn).unwrap();
        // As it was before anything needed an administrator.
        conn.execute_batch("DROP TABLE push_queue").unwrap();
        let before = include_str!("push.sql").replace(", 'attention'", "");
        conn.execute_batch(&before).unwrap();
        conn.execute_batch(
            "INSERT INTO users(id,email,display_name,role,created_at)
                 VALUES ('u','u@example.test','U','member',1);
             INSERT INTO devices(id,user_id,name,created_at) VALUES ('d','u','D',1);
             INSERT INTO push_devices(device_id,platform,environment,updated_at)
                 VALUES ('d','ios','production',1);
             INSERT INTO push_queue(device_id,topic,id,mark,due_ms,tries)
                 VALUES ('d','message','r',5,6,7);",
        )
        .unwrap();
        let needed = "INSERT INTO push_queue(device_id,topic,id,mark,due_ms)
                          VALUES ('d','attention','disk:files',8,9)";
        assert!(conn.execute(needed, []).is_err());
        let row = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        for _ in 0..2 {
            run_migrations(&conn).unwrap();
            assert_eq!(
                row(
                    "SELECT json_group_array(json_array(device_id,topic,id,mark,due_ms,tries))
                     FROM push_queue INDEXED BY pushes_by_time WHERE due_ms > 0"
                ),
                r#"[["d","message","r",5,6,7]]"#
            );
        }
        conn.execute(needed, []).unwrap();
    }

    #[test]
    fn opening_again_passes_and_a_migration_that_fails_is_told() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        run_migrations(&conn).unwrap();
        conn.execute(
            "INSERT INTO device_auth_sessions
                (device_code, user_code, host_name, mode, status, host_token, expires_at, created_at)
             VALUES ('dc_a', 'A', 'host', 'personal', 'approved', 'pod_ht_left', 1, 0)",
            [],
        )
        .unwrap();
        run_migrations(&conn).unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM device_auth_sessions WHERE host_token IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);

        let broken = Connection::open_in_memory().unwrap();
        broken.execute_batch(SCHEMA_SQL).unwrap();
        broken
            .execute_batch("DROP TABLE skills; CREATE VIEW skills AS SELECT 1 AS id;")
            .unwrap();
        assert!(run_migrations(&broken).is_err());
    }
}
