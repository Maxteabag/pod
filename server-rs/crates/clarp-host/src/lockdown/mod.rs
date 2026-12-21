//! Host-enforced, un-bypassable Lockdown Mode (feature `lockdown_mode`).
//!
//! While Lockdown is active on Host server time (`until_ms > now_ms`):
//! - Background agents keep running quietly without being killed or paused.
//! - All APNs/FCM push notifications, badge wakes, and Live Activity updates are suppressed.
//! - User chat/prompt/steer sends are rejected with HTTP `423 Locked`.
//! - Recordings (`/recordings*`) and Lockdown Notes (`/lockdown/notes`) stay 100% open.
//! - An active lock can ONLY be extended (`until_ms > current until_ms`), never cancelled or
//!   shortened via any API route.
//! - Future recurring schedules are freely editable and auto-trigger on server time without ever
//!   weakening or cancelling an already active lock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::edge::{ApiError, App};

mod routes;
pub mod schedule;
mod store;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

pub use routes::routes;
pub use schedule::LockdownSchedule;
pub use store::LockdownNote;
use store::{LockRow, Store, StoreError};

/// How often the background ticker evaluates recurring schedules.
const TICK_INTERVAL: Duration = Duration::from_secs(5);

/// Compact Lockdown status embedded in `/status`, `/agents/snapshot`, `/server-info`, and SSE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LockdownSummary {
    pub active: bool,
    pub until_ms: Option<i64>,
    pub remaining_seconds: i64,
    pub started_at_ms: Option<i64>,
    pub active_schedule_id: Option<String>,
    pub label: String,
}

impl LockdownSummary {
    fn from_row(row: &LockRow, now_ms: i64) -> Self {
        if row.until_ms > now_ms {
            let remaining_ms = row.until_ms.saturating_sub(now_ms);
            let remaining_seconds = remaining_ms.saturating_add(999) / 1000;
            Self {
                active: true,
                until_ms: Some(row.until_ms),
                remaining_seconds,
                started_at_ms: (row.started_at_ms > 0).then_some(row.started_at_ms),
                active_schedule_id: row.active_schedule_id.clone(),
                label: row.label.clone(),
            }
        } else {
            Self {
                active: false,
                until_ms: None,
                remaining_seconds: 0,
                started_at_ms: None,
                active_schedule_id: None,
                label: String::new(),
            }
        }
    }

    pub fn inactive() -> Self {
        Self {
            active: false,
            until_ms: None,
            remaining_seconds: 0,
            started_at_ms: None,
            active_schedule_id: None,
            label: String::new(),
        }
    }
}

/// Full response for `GET /lockdown`.
#[derive(Debug, Clone, Serialize)]
pub struct LockdownDocument {
    pub active: bool,
    pub until_ms: Option<i64>,
    pub remaining_seconds: i64,
    pub started_at_ms: Option<i64>,
    pub active_schedule_id: Option<String>,
    pub label: String,
    pub schedules: Vec<LockdownSchedule>,
    pub notes: Vec<LockdownNote>,
}

/// The Host's Lockdown Mode desk.
pub struct Desk {
    store: Mutex<Store>,
    cached_until_ms: AtomicI64,
    revision: AtomicU64,
    wake: Notify,
}

impl Desk {
    /// Opens (or creates) `lockdown.sqlite` at `path` and primes the in-memory lock cache.
    pub fn open(path: PathBuf) -> Result<Arc<Self>, String> {
        let store = Store::open(&path).map_err(|e| format!("lockdown store: {e:?}"))?;
        let initial_until = store.read_state().map(|r| r.until_ms).unwrap_or(0);
        Ok(Arc::new(Self {
            store: Mutex::new(store),
            cached_until_ms: AtomicI64::new(initial_until),
            revision: AtomicU64::new(0),
            wake: Notify::new(),
        }))
    }

    /// Lock-free fast-path check for hot paths (`/send`, pushers, Live Activities).
    pub fn is_active(&self, now_ms: i64) -> bool {
        self.cached_until_ms.load(Ordering::Acquire) > now_ms
    }

    /// Returns `Some(summary)` when Lockdown is currently active on server time.
    pub fn active_status(&self, now_ms: i64) -> Option<LockdownSummary> {
        if !self.is_active(now_ms) {
            return None;
        }
        let summary = self.summary(now_ms);
        summary.active.then_some(summary)
    }

    /// Current compact Lockdown status for `/status`, `/agents/snapshot`, `/server-info`, SSE.
    pub fn summary(&self, now_ms: i64) -> LockdownSummary {
        let Ok(store) = self.store.lock() else {
            return LockdownSummary::inactive();
        };
        let row = store.read_state().unwrap_or_default();
        self.cached_until_ms.store(row.until_ms, Ordering::Release);
        LockdownSummary::from_row(&row, now_ms)
    }

    /// Cache key tuple for `/agents/snapshot` so cached responses invalidate on lock transitions.
    pub fn cache_tag(&self, now_ms: i64) -> (bool, Option<i64>, u64) {
        let until = self.cached_until_ms.load(Ordering::Acquire);
        let active = until > now_ms;
        (
            active,
            active.then_some(until),
            self.revision.load(Ordering::Acquire),
        )
    }

    /// Caps snapshot cache TTL when locked so a locked snapshot is never served after expiry.
    pub fn ttl_cap_ms(&self, now_ms: i64) -> Option<i64> {
        let until = self.cached_until_ms.load(Ordering::Acquire);
        (until > now_ms).then(|| until.saturating_sub(now_ms).max(1))
    }

    /// Full document for `GET /lockdown`.
    pub(crate) fn document(&self, now_ms: i64) -> Result<LockdownDocument, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let row = store.read_state()?;
        self.cached_until_ms.store(row.until_ms, Ordering::Release);
        let summary = LockdownSummary::from_row(&row, now_ms);
        let schedules = store.list_schedules()?;
        let notes = store.list_notes()?;
        Ok(LockdownDocument {
            active: summary.active,
            until_ms: summary.until_ms,
            remaining_seconds: summary.remaining_seconds,
            started_at_ms: summary.started_at_ms,
            active_schedule_id: summary.active_schedule_id,
            label: summary.label,
            schedules,
            notes,
        })
    }

    pub(crate) fn start(
        &self,
        now_ms: i64,
        target_until_ms: i64,
        label: Option<String>,
    ) -> Result<LockdownSummary, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let row = store.start(now_ms, target_until_ms, label)?;
        self.cached_until_ms.store(row.until_ms, Ordering::Release);
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(LockdownSummary::from_row(&row, now_ms))
    }

    pub(crate) fn extend(
        &self,
        now_ms: i64,
        target_until_ms: i64,
    ) -> Result<LockdownSummary, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let row = store.extend(now_ms, target_until_ms)?;
        self.cached_until_ms.store(row.until_ms, Ordering::Release);
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(LockdownSummary::from_row(&row, now_ms))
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
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let schedule =
            store.create_schedule(now_ms, name, enabled, days, start_time, end_time, timezone)?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(schedule)
    }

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
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let schedule = store.update_schedule(
            now_ms, id, name, enabled, days, start_time, end_time, timezone,
        )?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(schedule)
    }

    pub(crate) fn delete_schedule(&self, id: &str) -> Result<(), StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        store.delete_schedule(id)?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(())
    }

    pub(crate) fn list_notes(&self) -> Result<Vec<LockdownNote>, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        store.list_notes()
    }

    pub(crate) fn create_note(&self, now_ms: i64, text: &str) -> Result<LockdownNote, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let note = store.create_note(now_ms, text)?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        Ok(note)
    }

    pub(crate) fn update_note(
        &self,
        now_ms: i64,
        id: &str,
        text: Option<&str>,
        processed: Option<bool>,
    ) -> Result<LockdownNote, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let note = store.update_note(now_ms, id, text, processed)?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        Ok(note)
    }

    pub(crate) fn delete_note(&self, id: &str) -> Result<(), StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        store.delete_note(id)?;
        self.revision.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// Evaluates natural expiry and recurring schedules at `now_ms`.
    /// Returns `Some(LockdownSummary)` when the active lock state changed (expired or triggered).
    pub fn tick(&self, now_ms: i64) -> Option<LockdownSummary> {
        let Ok(store) = self.store.lock() else {
            return None;
        };
        let mut changed = false;
        if store.clear_if_expired(now_ms).unwrap_or(false) {
            self.cached_until_ms.store(0, Ordering::Release);
            changed = true;
        }
        if let Ok(Some(row)) = store.evaluate_schedules(now_ms) {
            self.cached_until_ms.store(row.until_ms, Ordering::Release);
            changed = true;
        }
        if !changed {
            return None;
        }
        self.revision.fetch_add(1, Ordering::AcqRel);
        let row = store.read_state().unwrap_or_default();
        Some(LockdownSummary::from_row(&row, now_ms))
    }

    /// Next sleep duration for the background ticker: wakes at `until_ms` if sooner than `TICK_INTERVAL`.
    fn next_sleep(&self, now_ms: i64) -> Duration {
        let until = self.cached_until_ms.load(Ordering::Acquire);
        if until > now_ms {
            let remaining_ms = u64::try_from(until.saturating_sub(now_ms)).unwrap_or(u64::MAX);
            Duration::from_millis(remaining_ms).min(TICK_INTERVAL)
        } else {
            TICK_INTERVAL
        }
    }
}

/// Standard HTTP `423 Locked` response when a user attempts to send/prompt/steer during Lockdown.
pub fn locked_response(summary: &LockdownSummary) -> Response {
    (StatusCode::LOCKED, Json(locked_body(summary))).into_response()
}

/// Standard `ApiError` carrying HTTP `423 Locked` for handlers returning `Result<_, ApiError>`.
pub fn locked_api_error(summary: &LockdownSummary) -> ApiError {
    ApiError::custom(
        StatusCode::LOCKED,
        "Lockdown mode is active",
        locked_body(summary),
    )
}

fn locked_body(summary: &LockdownSummary) -> Value {
    json!({
        "ok": false,
        "error": "lockdown_active",
        "message": "Lockdown mode is active",
        "until_ms": summary.until_ms,
        "remaining_seconds": summary.remaining_seconds,
    })
}

/// Publishes the `lockdown-changed` SSE event to all connected clients.
pub(crate) fn broadcast_changed(app: &App, summary: &LockdownSummary, now_ms: i64) {
    app.hub.publish(
        json!({
            "type": "lockdown-changed",
            "active": summary.active,
            "until_ms": summary.until_ms,
            "remaining_seconds": summary.remaining_seconds,
            "started_at_ms": summary.started_at_ms,
            "active_schedule_id": summary.active_schedule_id,
            "label": summary.label,
            "ts": now_ms,
        }),
        now_ms,
    );
}

/// Starts the background Lockdown Mode ticker that evaluates schedules and expires finished locks.
pub fn run(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        loop {
            let now_ms = app.clock.now_ms();
            if let Some(summary) = app.lockdown.tick(now_ms) {
                broadcast_changed(&app, &summary, now_ms);
            }
            let sleep = app.lockdown.next_sleep(app.clock.now_ms());
            tokio::select! {
                () = tokio::time::sleep(sleep) => {}
                () = app.lockdown.wake.notified() => {}
            }
        }
    });
}
