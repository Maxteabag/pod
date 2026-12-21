//! SQLite persistence for Lockdown Mode (`lockdown.sqlite`).
//!
//! Enforces the core monotonic invariant in storage: while a lock is active (`until_ms > now_ms`),
//! `until_ms` can only increase and can never be shortened or cancelled.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::schedule::{LockdownSchedule, active_window_for, validate_schedule_fields};

/// Maximum single start/extend duration (365 days in seconds).
pub(crate) const MAX_DURATION_SECONDS: i64 = 365 * 24 * 60 * 60;

/// Raw persisted active-lock row.
#[derive(Debug, Clone, Default)]
pub(crate) struct LockRow {
    pub until_ms: i64,
    pub started_at_ms: i64,
    pub active_schedule_id: Option<String>,
    pub label: String,
}

/// A lightweight note captured during (or outside) Lockdown Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockdownNote {
    pub id: String,
    pub text: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub processed: bool,
}

/// Domain errors from Lockdown store mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreError {
    BadInput(String),
    CannotShorten { until_ms: i64 },
    NotActive,
    NotFound(String),
    Db(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err.to_string())
    }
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
             );",
        )?;
        Ok(Self { conn })
    }

    pub(crate) fn read_state(&self) -> Result<LockRow, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT until_ms, started_at_ms, active_schedule_id, label
                 FROM lockdown_state WHERE id = 1",
                [],
                |r| {
                    Ok(LockRow {
                        until_ms: r.get(0)?,
                        started_at_ms: r.get(1)?,
                        active_schedule_id: r.get(2)?,
                        label: r.get(3)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default();
        Ok(row)
    }

    /// Starts a lock until `target_until_ms`.
    ///
    /// If a lock is already active (`current.until_ms > now_ms`), `target_until_ms` MUST be
    /// strictly greater than `current.until_ms`; otherwise returns `StoreError::CannotShorten`.
    pub(crate) fn start(
        &self,
        now_ms: i64,
        target_until_ms: i64,
        label: Option<String>,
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
        let current = self.read_state()?;
        let already_active = current.until_ms > now_ms;
        if already_active && target_until_ms <= current.until_ms {
            return Err(StoreError::CannotShorten {
                until_ms: current.until_ms,
            });
        }
        let started_at_ms = if already_active && current.started_at_ms > 0 {
            current.started_at_ms
        } else {
            now_ms
        };
        let next_label = match label {
            Some(l) => l.trim().chars().take(120).collect(),
            None if already_active => current.label,
            None => String::new(),
        };
        let next_schedule_id = if already_active {
            current.active_schedule_id
        } else {
            None
        };
        self.conn.execute(
            "UPDATE lockdown_state
             SET until_ms = ?1, started_at_ms = ?2, active_schedule_id = ?3, label = ?4, updated_at_ms = ?5
             WHERE id = 1",
            params![
                target_until_ms,
                started_at_ms,
                next_schedule_id,
                next_label,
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
            self.conn.execute(
                "UPDATE lockdown_state
                 SET until_ms = 0, started_at_ms = 0, active_schedule_id = NULL, label = '', updated_at_ms = ?1
                 WHERE id = 1",
                params![now_ms],
            )?;
            return Ok(true);
        }
        Ok(false)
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

    pub(crate) fn list_schedules(&self) -> Result<Vec<LockdownSchedule>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, enabled, days_json, start_time, end_time, timezone, created_at_ms, updated_at_ms
             FROM lockdown_schedules
             ORDER BY created_at_ms ASC",
        )?;
        let schedules = stmt
            .query_map([], |r| {
                let days_json: String = r.get(3)?;
                let days: Vec<u8> = serde_json::from_str(&days_json).unwrap_or_default();
                Ok(LockdownSchedule {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    enabled: r.get::<_, i64>(2)? != 0,
                    days,
                    start_time: r.get(4)?,
                    end_time: r.get(5)?,
                    timezone: r.get(6)?,
                    created_at_ms: r.get(7)?,
                    updated_at_ms: r.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(schedules)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_schedule(
        &self,
        now_ms: i64,
        name: String,
        enabled: bool,
        days: &[u8],
        start_time: &str,
        end_time: &str,
        timezone: &str,
    ) -> Result<LockdownSchedule, StoreError> {
        let (days, start_time, end_time, timezone) =
            validate_schedule_fields(days, start_time, end_time, timezone)
                .map_err(StoreError::BadInput)?;
        let id = format!("lks-{}", crate::ids::hex(6));
        let name: String = name.trim().chars().take(120).collect();
        let days_json = serde_json::to_string(&days).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO lockdown_schedules
             (id, name, enabled, days_json, start_time, end_time, timezone, last_triggered_window_ms, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)",
            params![
                id,
                name,
                i64::from(enabled),
                days_json,
                start_time,
                end_time,
                timezone,
                now_ms,
                now_ms
            ],
        )?;
        Ok(LockdownSchedule {
            id,
            name,
            enabled,
            days,
            start_time,
            end_time,
            timezone,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Updates a future schedule. NEVER touches `lockdown_state`!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_schedule(
        &self,
        now_ms: i64,
        id: &str,
        name: Option<String>,
        enabled: Option<bool>,
        days: Option<Vec<u8>>,
        start_time: Option<String>,
        end_time: Option<String>,
        timezone: Option<String>,
    ) -> Result<LockdownSchedule, StoreError> {
        let existing = self
            .list_schedules()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| StoreError::NotFound("schedule not found".to_string()))?;

        let next_name: String = name
            .unwrap_or(existing.name)
            .trim()
            .chars()
            .take(120)
            .collect();
        let next_enabled = enabled.unwrap_or(existing.enabled);
        let raw_days = days.unwrap_or(existing.days);
        let raw_start = start_time.unwrap_or(existing.start_time);
        let raw_end = end_time.unwrap_or(existing.end_time);
        let raw_tz = timezone.unwrap_or(existing.timezone);

        let (next_days, next_start, next_end, next_tz) =
            validate_schedule_fields(&raw_days, &raw_start, &raw_end, &raw_tz)
                .map_err(StoreError::BadInput)?;
        let days_json = serde_json::to_string(&next_days).unwrap_or_else(|_| "[]".to_string());

        self.conn.execute(
            "UPDATE lockdown_schedules
             SET name = ?1, enabled = ?2, days_json = ?3, start_time = ?4, end_time = ?5, timezone = ?6, updated_at_ms = ?7
             WHERE id = ?8",
            params![
                next_name,
                i64::from(next_enabled),
                days_json,
                next_start,
                next_end,
                next_tz,
                now_ms,
                id
            ],
        )?;

        Ok(LockdownSchedule {
            id: existing.id,
            name: next_name,
            enabled: next_enabled,
            days: next_days,
            start_time: next_start,
            end_time: next_end,
            timezone: next_tz,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Deletes a future schedule. NEVER touches `lockdown_state`!
    pub(crate) fn delete_schedule(&self, id: &str) -> Result<(), StoreError> {
        let affected = self
            .conn
            .execute("DELETE FROM lockdown_schedules WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound("schedule not found".to_string()));
        }
        Ok(())
    }

    pub(crate) fn list_notes(&self) -> Result<Vec<LockdownNote>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, text, created_at_ms, updated_at_ms, processed
             FROM lockdown_notes
             ORDER BY created_at_ms DESC",
        )?;
        let notes = stmt
            .query_map([], |r| {
                Ok(LockdownNote {
                    id: r.get(0)?,
                    text: r.get(1)?,
                    created_at_ms: r.get(2)?,
                    updated_at_ms: r.get(3)?,
                    processed: r.get::<_, i64>(4)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(notes)
    }

    pub(crate) fn create_note(&self, now_ms: i64, text: &str) -> Result<LockdownNote, StoreError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(StoreError::BadInput("note text is required".to_string()));
        }
        if trimmed.len() > 32 * 1024 {
            return Err(StoreError::BadInput(
                "note text exceeds 32 KiB limit".to_string(),
            ));
        }
        let id = format!("lkn-{}", crate::ids::hex(6));
        self.conn.execute(
            "INSERT INTO lockdown_notes (id, text, created_at_ms, updated_at_ms, processed)
             VALUES (?1, ?2, ?3, ?4, 0)",
            params![id, trimmed, now_ms, now_ms],
        )?;
        Ok(LockdownNote {
            id,
            text: trimmed.to_string(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            processed: false,
        })
    }

    pub(crate) fn update_note(
        &self,
        now_ms: i64,
        id: &str,
        text: Option<&str>,
        processed: Option<bool>,
    ) -> Result<LockdownNote, StoreError> {
        let existing: Option<LockdownNote> = self
            .conn
            .query_row(
                "SELECT id, text, created_at_ms, updated_at_ms, processed
                 FROM lockdown_notes WHERE id = ?1",
                params![id],
                |r| {
                    Ok(LockdownNote {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        created_at_ms: r.get(2)?,
                        updated_at_ms: r.get(3)?,
                        processed: r.get::<_, i64>(4)? != 0,
                    })
                },
            )
            .optional()?;
        let existing =
            existing.ok_or_else(|| StoreError::NotFound("note not found".to_string()))?;

        let next_text = match text {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(StoreError::BadInput(
                        "note text cannot be empty".to_string(),
                    ));
                }
                if trimmed.len() > 32 * 1024 {
                    return Err(StoreError::BadInput(
                        "note text exceeds 32 KiB limit".to_string(),
                    ));
                }
                trimmed.to_string()
            }
            None => existing.text,
        };
        let next_processed = processed.unwrap_or(existing.processed);
        self.conn.execute(
            "UPDATE lockdown_notes SET text = ?1, processed = ?2, updated_at_ms = ?3 WHERE id = ?4",
            params![next_text, i64::from(next_processed), now_ms, id],
        )?;
        Ok(LockdownNote {
            id: existing.id,
            text: next_text,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now_ms,
            processed: next_processed,
        })
    }

    pub(crate) fn delete_note(&self, id: &str) -> Result<(), StoreError> {
        let affected = self
            .conn
            .execute("DELETE FROM lockdown_notes WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound("note not found".to_string()));
        }
        Ok(())
    }
}
