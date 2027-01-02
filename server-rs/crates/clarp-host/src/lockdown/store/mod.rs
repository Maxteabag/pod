//! SQLite persistence for Lockdown Mode (`lockdown.sqlite`).
//!
//! Enforces the core monotonic invariant in storage: while a lock is active (`until_ms > now_ms`),
//! `until_ms` can only increase, can never be shortened or cancelled, and the active
//! `allowed_sessions` whitelist snapshot is frozen and can never be expanded.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::schedule::{LockdownSchedule, active_window_for, validate_schedule_fields};

/// Maximum single start/extend duration (365 days in seconds).
pub(crate) const MAX_DURATION_SECONDS: i64 = 365 * 24 * 60 * 60;

/// Minimum preset default duration (5 minutes).
pub(crate) const MIN_PRESET_DURATION_MINS: i64 = 5;

/// Maximum preset default duration (7 days = 10,080 minutes).
pub(crate) const MAX_PRESET_DURATION_MINS: i64 = 7 * 24 * 60;

/// Built-in default preset ID ("Full Lockdown", 0 whitelisted agents).
pub const BUILTIN_FULL_PRESET_ID: &str = "lkp-full";

/// Scope of an active Lockdown session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockdownScope {
    /// Applies to every device and desktop connected to this Host.
    #[default]
    AllDevices,
    /// Applies only to the single paired device identified by `locked_device_id`.
    Device,
}

impl LockdownScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllDevices => "all_devices",
            Self::Device => "device",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "all_devices" => Some(Self::AllDevices),
            "device" => Some(Self::Device),
            _ => None,
        }
    }
}

/// Raw persisted active-lock row.
#[derive(Debug, Clone, Default)]
pub(crate) struct LockRow {
    pub until_ms: i64,
    pub started_at_ms: i64,
    pub active_schedule_id: Option<String>,
    pub label: String,
    pub active_preset_id: Option<String>,
    pub active_preset_name: String,
    pub allowed_sessions: Vec<String>,
    pub scope: LockdownScope,
    pub locked_device_id: Option<String>,
    pub locked_device_name: Option<String>,
}

/// A named Lockdown Mode preset with an optional whitelist of agent sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockdownPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub allowed_sessions: Vec<String>,
    pub default_duration_mins: i64,
    pub is_default: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// File or image attachment linked to a Lockdown Quick Note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockdownAttachment {
    pub upload_id: String,
    pub filename: String,
    pub url: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub size_bytes: u64,
}

/// A lightweight note captured during (or outside) Lockdown Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockdownNote {
    pub id: String,
    pub text: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub processed: bool,
    #[serde(default)]
    pub attachments: Vec<LockdownAttachment>,
}

/// Domain errors from Lockdown store mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreError {
    BadInput(String),
    CannotShorten { until_ms: i64 },
    CannotModifyWhitelist,
    CannotModifyScope,
    NotActive,
    NotFound(String),
    Db(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err.to_string())
    }
}

/// The sessions a list allows, each once and whole. None is left out: a lock freezes the list,
/// so a session dropped here would stay locked out until the lock ends.
pub(crate) fn normalize_sessions(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    raw.iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty() && seen.insert(item.to_ascii_lowercase()))
        .map(str::to_owned)
        .collect()
}

fn validate_attachments(
    raw: Vec<LockdownAttachment>,
) -> Result<Vec<LockdownAttachment>, StoreError> {
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::new();
    for mut att in raw {
        for field in [
            &mut att.upload_id,
            &mut att.filename,
            &mut att.url,
            &mut att.mime_type,
            &mut att.kind,
        ] {
            *field = field.trim().to_string();
        }
        if att.upload_id.is_empty() || att.filename.is_empty() {
            return Err(StoreError::BadInput(
                "attachment upload_id and filename are required".to_string(),
            ));
        }
        if att.url.is_empty() {
            att.url = format!("/uploads/{}/content", att.upload_id);
        }
        if seen.insert(att.upload_id.clone()) {
            out.push(att);
        }
    }
    Ok(out)
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == column);
    drop(stmt);
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
    }
    Ok(())
}

pub(crate) struct Store {
    conn: Connection,
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS lockdown_state (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 until_ms INTEGER NOT NULL DEFAULT 0,
                 started_at_ms INTEGER NOT NULL DEFAULT 0,
                 active_schedule_id TEXT,
                 label TEXT NOT NULL DEFAULT '',
                 updated_at_ms INTEGER NOT NULL DEFAULT 0
             );
             INSERT OR IGNORE INTO lockdown_state (id, until_ms, started_at_ms, active_schedule_id, label, updated_at_ms)
             VALUES (1, 0, 0, NULL, '', 0);
             CREATE TABLE IF NOT EXISTS lockdown_schedules (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL DEFAULT '',
                 enabled INTEGER NOT NULL DEFAULT 1,
                 days_json TEXT NOT NULL,
                 start_time TEXT NOT NULL,
                 end_time TEXT NOT NULL,
                 timezone TEXT NOT NULL DEFAULT '',
                 last_triggered_window_ms INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS lockdown_notes (
                 id TEXT PRIMARY KEY,
                 text TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL,
                 processed INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS lockdown_presets (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 allowed_sessions_json TEXT NOT NULL DEFAULT '[]',
                 default_duration_mins INTEGER NOT NULL DEFAULT 60,
                 is_default INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );",
        )?;
        // Additive schema migrations for Lockdown Mode v2.
        ensure_column(&conn, "lockdown_state", "active_preset_id", "TEXT")?;
        ensure_column(
            &conn,
            "lockdown_state",
            "active_preset_name",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        ensure_column(
            &conn,
            "lockdown_state",
            "allowed_sessions_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        ensure_column(
            &conn,
            "lockdown_notes",
            "attachments_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        // Additive schema migrations for per-device Lockdown scope (`lockdown_device_scope`).
        ensure_column(
            &conn,
            "lockdown_state",
            "scope",
            "TEXT NOT NULL DEFAULT 'all_devices'",
        )?;
        ensure_column(&conn, "lockdown_state", "locked_device_id", "TEXT")?;
        ensure_column(&conn, "lockdown_state", "locked_device_name", "TEXT")?;

        // Seed built-in Full Lockdown preset if not already present.
        conn.execute(
            "INSERT OR IGNORE INTO lockdown_presets
             (id, name, description, allowed_sessions_json, default_duration_mins, is_default, created_at_ms, updated_at_ms)
             VALUES (?1, 'Full Lockdown', 'Blocks all agent chats. Only Recorder, Quick Notes, and Uploads stay open.', '[]', 60, 1, 0, 0)",
            params![BUILTIN_FULL_PRESET_ID],
        )?;

        conn.execute_batch("CREATE TABLE IF NOT EXISTS review_periods(
            started INTEGER PRIMARY KEY, ended INTEGER NOT NULL, allowed TEXT NOT NULL);
            CREATE TRIGGER IF NOT EXISTS review_period_close AFTER UPDATE ON lockdown_state
            WHEN OLD.until_ms>0 AND (NEW.until_ms=0 OR NEW.started_at_ms!=OLD.started_at_ms)
            BEGIN
                INSERT OR REPLACE INTO review_periods VALUES(
                    OLD.started_at_ms,min(OLD.until_ms,NEW.updated_at_ms),OLD.allowed_sessions_json);
            END;")?;
        Ok(Self { conn })
    }

    pub(crate) fn read_state(&self) -> Result<LockRow, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT until_ms, started_at_ms, active_schedule_id, label,
                        active_preset_id, active_preset_name, allowed_sessions_json,
                        scope, locked_device_id, locked_device_name
                 FROM lockdown_state WHERE id = 1",
                [],
                |r| {
                    let allowed_json: String = r.get(6)?;
                    let allowed_sessions: Vec<String> =
                        serde_json::from_str(&allowed_json).unwrap_or_default();
                    let scope_str: String = r.get(7)?;
                    let scope = LockdownScope::parse(&scope_str).unwrap_or_default();
                    Ok(LockRow {
                        until_ms: r.get(0)?,
                        started_at_ms: r.get(1)?,
                        active_schedule_id: r.get(2)?,
                        label: r.get(3)?,
                        active_preset_id: r.get(4)?,
                        active_preset_name: r.get(5)?,
                        allowed_sessions,
                        scope,
                        locked_device_id: r.get(8)?,
                        locked_device_name: r.get(9)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default();
        Ok(row)
    }

    /// Starts a lock until `target_until_ms`, freezing the active preset, `allowed_sessions`,
    /// and device scope (`all_devices` or `device`).
    ///
    /// If a lock is already active (`current.until_ms > now_ms`), `target_until_ms` MUST be
    /// strictly greater than `current.until_ms` (otherwise `StoreError::CannotShorten`), any
    /// attempt to switch presets or expand the active whitelist is rejected with
    /// `StoreError::CannotModifyWhitelist`, and any attempt to alter or drop the active
    /// `scope` / `locked_device_id` is rejected with `StoreError::CannotModifyScope`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        &self,
        now_ms: i64,
        target_until_ms: i64,
        label: Option<String>,
        preset_id: Option<String>,
        allowed_sessions: Option<Vec<String>>,
        requested_scope: Option<LockdownScope>,
        locked_device_id: Option<String>,
        locked_device_name: Option<String>,
    ) -> Result<LockRow, StoreError> {
        if target_until_ms <= now_ms {
            return Err(StoreError::BadInput(
                "until_ms must be in the future".to_string(),
            ));
        }
        let max_until = now_ms.saturating_add(MAX_DURATION_SECONDS.saturating_mul(1000));
        if target_until_ms > max_until {
            return Err(StoreError::BadInput(format!(
                "lockdown duration exceeds maximum of {MAX_DURATION_SECONDS} seconds"
            )));
        }
        let normalized_device_id = locked_device_id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        let normalized_device_name = locked_device_name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());

        if requested_scope == Some(LockdownScope::Device) && normalized_device_id.is_none() {
            return Err(StoreError::BadInput(
                "device_id is required for device-only lockdown".to_string(),
            ));
        }

        let current = self.read_state()?;
        let already_active = current.until_ms > now_ms;
        if already_active {
            match current.scope {
                LockdownScope::AllDevices => {
                    if let Some(req_scope) = requested_scope
                        && req_scope != LockdownScope::AllDevices
                    {
                        return Err(StoreError::CannotModifyScope);
                    }
                }
                LockdownScope::Device => {
                    if let Some(req_scope) = requested_scope
                        && req_scope != LockdownScope::Device
                    {
                        return Err(StoreError::CannotModifyScope);
                    }
                    if normalized_device_id != current.locked_device_id {
                        return Err(StoreError::CannotModifyScope);
                    }
                }
            }
            if target_until_ms <= current.until_ms {
                return Err(StoreError::CannotShorten {
                    until_ms: current.until_ms,
                });
            }
            if let Some(ref pid) = preset_id {
                let trimmed = pid.trim();
                if !trimmed.is_empty() && current.active_preset_id.as_deref() != Some(trimmed) {
                    return Err(StoreError::CannotModifyWhitelist);
                }
            }
            if let Some(ref requested) = allowed_sessions {
                let normalized = normalize_sessions(requested);
                let expands = normalized.iter().any(|sess| {
                    !current
                        .allowed_sessions
                        .iter()
                        .any(|cur| cur.eq_ignore_ascii_case(sess))
                });
                if expands {
                    return Err(StoreError::CannotModifyWhitelist);
                }
            }
        }

        let started_at_ms = if already_active && current.started_at_ms > 0 {
            current.started_at_ms
        } else {
            now_ms
        };
        let (next_preset_id, next_preset_name, next_allowed) = if already_active {
            (
                current.active_preset_id,
                current.active_preset_name,
                current.allowed_sessions,
            )
        } else if let Some(pid) = preset_id
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
        {
            let preset = self
                .get_preset(&pid)?
                .ok_or_else(|| StoreError::NotFound("preset not found".to_string()))?;
            (Some(preset.id), preset.name, preset.allowed_sessions)
        } else if let Some(sessions) = allowed_sessions {
            (None, String::new(), normalize_sessions(&sessions))
        } else {
            (None, String::new(), Vec::new())
        };

        let (next_scope, next_device_id, next_device_name) = if already_active {
            (
                current.scope,
                current.locked_device_id,
                current.locked_device_name,
            )
        } else {
            let scope = requested_scope.unwrap_or(LockdownScope::AllDevices);
            match scope {
                LockdownScope::AllDevices => (LockdownScope::AllDevices, None, None),
                LockdownScope::Device => (
                    LockdownScope::Device,
                    normalized_device_id,
                    normalized_device_name,
                ),
            }
        };

        let next_label = match label {
            Some(l) => l.trim().to_string(),
            None if already_active => current.label,
            None if !next_preset_name.is_empty() => next_preset_name.clone(),
            None => String::new(),
        };
        let next_schedule_id = if already_active {
            current.active_schedule_id
        } else {
            None
        };
        let allowed_json =
            serde_json::to_string(&next_allowed).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "UPDATE lockdown_state
             SET until_ms = ?1, started_at_ms = ?2, active_schedule_id = ?3, label = ?4,
                 active_preset_id = ?5, active_preset_name = ?6, allowed_sessions_json = ?7,
                 scope = ?8, locked_device_id = ?9, locked_device_name = ?10,
                 updated_at_ms = ?11
             WHERE id = 1",
            params![
                target_until_ms,
                started_at_ms,
                next_schedule_id,
                next_label,
                next_preset_id,
                next_preset_name,
                allowed_json,
                next_scope.as_str(),
                next_device_id,
                next_device_name,
                now_ms
            ],
        )?;
        self.read_state()
    }

    /// Extends an active lock to `target_until_ms`.
    ///
    /// Strictly requires an active lock AND `target_until_ms > current.until_ms`.
    pub(crate) fn extend(&self, now_ms: i64, target_until_ms: i64) -> Result<LockRow, StoreError> {
        let current = self.read_state()?;
        if current.until_ms <= now_ms {
            return Err(StoreError::NotActive);
        }
        if target_until_ms <= current.until_ms {
            return Err(StoreError::CannotShorten {
                until_ms: current.until_ms,
            });
        }
        let max_until = current
            .until_ms
            .saturating_add(MAX_DURATION_SECONDS.saturating_mul(1000));
        if target_until_ms > max_until {
            return Err(StoreError::BadInput(format!(
                "lockdown extension exceeds maximum of {MAX_DURATION_SECONDS} seconds"
            )));
        }
        self.conn.execute(
            "UPDATE lockdown_state SET until_ms = ?1, updated_at_ms = ?2 WHERE id = 1",
            params![target_until_ms, now_ms],
        )?;
        self.read_state()
    }

    /// Clears a lock ONLY when server time has genuinely passed `until_ms`.
    /// Returns `Ok(true)` if an expired lock was cleared.
    pub(crate) fn clear_if_expired(&self, now_ms: i64) -> Result<bool, StoreError> {
        let current = self.read_state()?;
        if current.until_ms > 0 && current.until_ms <= now_ms {
            self.clear(now_ms)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Ends an active lock before its time. A schedule whose window it was does not start it
    /// again until its next window.
    pub(crate) fn end(&self, now_ms: i64) -> Result<LockRow, StoreError> {
        if self.read_state()?.until_ms <= now_ms {
            return Err(StoreError::NotActive);
        }
        self.clear(now_ms)?;
        self.read_state()
    }

    fn clear(&self, now_ms: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE lockdown_state
             SET until_ms = 0, started_at_ms = 0, active_schedule_id = NULL, label = '',
                 active_preset_id = NULL, active_preset_name = '', allowed_sessions_json = '[]',
                 scope = 'all_devices', locked_device_id = NULL, locked_device_name = NULL,
                 updated_at_ms = ?1
             WHERE id = 1",
            params![now_ms],
        )?;
        Ok(())
    }

    /// Whether any schedule is on.
    pub(crate) fn has_enabled_schedule(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM lockdown_schedules WHERE enabled = 1)",
            [],
            |row| row.get(0),
        )?)
    }

    /// Evaluates all enabled schedules at `now_ms`.
    ///
    /// Returns `Ok(Some(LockRow))` if a schedule activated or extended Lockdown, or `Ok(None)`
    /// if no lock transition occurred. Never shortens an already active lock.
    pub(crate) fn evaluate_schedules(&self, now_ms: i64) -> Result<Option<LockRow>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, enabled, days_json, start_time, end_time, timezone,
                    last_triggered_window_ms, created_at_ms, updated_at_ms
             FROM lockdown_schedules
             WHERE enabled = 1
             ORDER BY created_at_ms ASC",
        )?;
        let rows: Vec<(LockdownSchedule, i64)> = stmt
            .query_map([], |r| {
                let days_json: String = r.get(3)?;
                let days: Vec<u8> = serde_json::from_str(&days_json).unwrap_or_default();
                Ok((
                    LockdownSchedule {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        enabled: r.get::<_, i64>(2)? != 0,
                        days,
                        start_time: r.get(4)?,
                        end_time: r.get(5)?,
                        timezone: r.get(6)?,
                        created_at_ms: r.get(8)?,
                        updated_at_ms: r.get(9)?,
                    },
                    r.get::<_, i64>(7)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut changed = false;
        let mut current = self.read_state()?;
        for (schedule, last_triggered_window_ms) in rows {
            let Some((window_start_ms, window_end_ms)) = active_window_for(&schedule, now_ms)
            else {
                continue;
            };
            if last_triggered_window_ms >= window_start_ms {
                continue;
            }
            // Mark this window as triggered so we don't re-trigger it repeatedly.
            self.conn.execute(
                "UPDATE lockdown_schedules SET last_triggered_window_ms = ?1 WHERE id = ?2",
                params![window_start_ms, schedule.id],
            )?;
            // Only activate or extend; never shorten an existing lock!
            if window_end_ms > current.until_ms {
                let already_active = current.until_ms > now_ms;
                let started_at_ms = if already_active && current.started_at_ms > 0 {
                    current.started_at_ms
                } else {
                    now_ms
                };
                let label = if already_active && !current.label.is_empty() {
                    current.label.clone()
                } else {
                    schedule.name.clone()
                };
                self.conn.execute(
                    "UPDATE lockdown_state
                     SET until_ms = ?1, started_at_ms = ?2, active_schedule_id = ?3, label = ?4, updated_at_ms = ?5
                     WHERE id = 1",
                    params![window_end_ms, started_at_ms, schedule.id, label, now_ms],
                )?;
                current = self.read_state()?;
                changed = true;
            }
        }
        Ok(changed.then_some(current))
    }

    // MARK: - Presets
}

mod presets;

mod items;

/// Time boundaries only, with the same exceptions as the live gate. The
/// transition to inactive and its history must survive a restart together.
pub(crate) struct ReviewPeriod {
    start: i64,
    end: i64,
    allowed: Vec<String>,
}
impl ReviewPeriod {
    pub(crate) fn blocks(&self, session: &str, at: i64) -> bool {
        (self.start..self.end).contains(&at)
            && !self
                .allowed
                .iter()
                .any(|s| s.eq_ignore_ascii_case(session.trim()))
    }
}
impl super::Desk {
    pub(crate) fn review_periods(&self, since: i64) -> Result<Vec<ReviewPeriod>, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("Lockdown unavailable".into()))?;
        let mut q=store.conn.prepare("SELECT started,ended,allowed FROM review_periods WHERE ended>? UNION ALL SELECT started_at_ms,until_ms,allowed_sessions_json FROM lockdown_state WHERE until_ms>?")?;
        let rows = q.query_map(params![since, since], |row| {
            let allowed: String = row.get(2)?;
            Ok(ReviewPeriod {
                start: row.get(0)?,
                end: row.get(1)?,
                allowed: serde_json::from_str(&allowed).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
