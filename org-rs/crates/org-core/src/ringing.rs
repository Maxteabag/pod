//! Whether anything of somebody's can ring now, for whoever calls them. A phone is made to ring, if
//! its app has registered for that. Any other device rings only while its app listens, and only the
//! app knows whether it shows a call.
use crate::{ApiError, AppState};
use rusqlite::Connection;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

/// What a phone is made to ring by, if it can be. `p` is its row in `push_devices`. The app has said
/// that it shows a call: any other would be ended for not showing one, and after a few of those the
/// phone hears of nothing more. And it has to know which organization it is.
pub const RUNG_BY: &str =
    "iif(EXISTS (SELECT 1 FROM json_each(p.features_json) WHERE value = 'org_call/1')
         AND p.origin LIKE 'https://%', p.voip, NULL)";

/// An app that was cut off, or whose server started again, is back by then.
const BACK_WITHIN: Duration = Duration::from_secs(60);

/// An app that listens to what happens in the organization, or did until just now.
struct Listener {
    device_id: String,
    /// Whether it shows a call that comes in, if it said so.
    rings: Option<bool>,
    left_at: OnceLock<Instant>,
}

impl Listener {
    fn is_near(&self) -> bool {
        let left = self.left_at.get();
        left.is_none_or(|at| at.elapsed() < BACK_WITHIN)
    }

    /// Whether it rings. `None`: nobody knows.
    fn can_ring(&self) -> Option<bool> {
        // One that could and is gone may be back any moment.
        let is_gone = self.left_at.get().is_some();
        self.rings.filter(|rings| !(is_gone && *rings))
    }
}

/// An app listens for as long as this is there.
pub struct Listening(Arc<Listener>);

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = self.0.left_at.set(Instant::now());
    }
}

/// The apps that listen to this server.
#[derive(Clone)]
pub struct Listeners {
    since: Instant,
    all: Arc<Mutex<Vec<Arc<Listener>>>>,
}

impl Default for Listeners {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            all: Arc::default(),
        }
    }
}

impl Listeners {
    /// The app on this device begins to listen. `rings`: whether it shows a call, if it says so.
    pub fn add(&self, device_id: &str, rings: Option<bool>) -> Listening {
        let listener = Arc::new(Listener {
            device_id: device_id.to_string(),
            rings,
            left_at: OnceLock::new(),
        });
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|other| other.is_near());
        all.push(listener.clone());
        Listening(listener)
    }

    fn near(&self) -> Vec<Arc<Listener>> {
        let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().filter(|one| one.is_near()).cloned().collect()
    }
}

impl AppState {
    /// Whether anything of this member's rings when somebody calls them now. `None`: nobody knows,
    /// and so nobody is told that nothing does. What they set for one conversation does not show.
    pub fn can_ring(&self, conn: &Connection, user_id: &str) -> Result<Option<bool>, ApiError> {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT d.id, p.platform IS 'ios', {RUNG_BY} IS NOT NULL
             FROM devices d LEFT JOIN push_devices p ON p.device_id = d.id
             WHERE d.user_id = ?1 AND d.revoked = 0 AND d.kind = 'app'
               AND d.private_from_ms IS NOT NULL"
        ))?;
        let devices =
            stmt.query_map([user_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let devices = devices.collect::<Result<Vec<(String, bool, bool)>, _>>()?;
        let listeners = self.listeners.near();
        // What each says. A phone that only shows a note of it may still bring its owner. One with
        // Android is told of no call.
        let mut said = Vec::new();
        for (id, is_told, rings) in &devices {
            if self.push.is_some() && *is_told {
                said.push(rings.then_some(true));
            }
            let apps = listeners.iter().filter(|app| app.device_id == *id);
            said.extend(apps.map(|app| app.can_ring()));
        }
        // After a start the apps are still on their way back.
        let is_known = !said.contains(&None) && self.listeners.since.elapsed() >= BACK_WITHIN;
        Ok(if said.contains(&Some(true)) {
            Some(true)
        } else {
            is_known.then_some(false)
        })
    }
}
