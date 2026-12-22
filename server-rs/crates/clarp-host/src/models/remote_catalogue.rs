//! Cached remote `catalogue.json` fallback (`<data_dir>/remote-catalogue-cache.json`).
//!
//! Fetches the canonical `catalogue.json` periodically (6h TTL, non-blocking background
//! refresh, skipped in sealed/offline test environments unless `POD_REMOTE_CATALOGUE_URL`
//! is explicitly configured), strictly validates the payload before atomically persisting,
//! and serves it as Layer 2 between live probes and the compiled-in bundled catalogue.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clarp_backend::catalogue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical GitHub raw URL for the Host's model catalogue.
pub const DEFAULT_REMOTE_CATALOGUE_URL: &str = "https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/crates/clarp-backend/src/catalogue.json";
/// Disk cache filename stored under `<data_dir>`.
pub const REMOTE_CATALOGUE_CACHE_FILE: &str = "remote-catalogue-cache.json";
/// 6-hour refresh TTL.
pub const REMOTE_CATALOGUE_TTL_MS: i64 = 6 * 60 * 60 * 1_000;
const REMOTE_CATALOGUE_SCHEMA: u32 = 1;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCatalogue {
    schema_version: u32,
    fetched_at_ms: i64,
    catalogue: Value,
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedCatalogue {
    pub value: Value,
    pub freshness: &'static str,
}

#[derive(Default)]
pub(crate) struct RemoteCatalogue {
    loaded: Mutex<Option<PersistedCatalogue>>,
    refreshing: AtomicBool,
}

fn cache_path(data_dir: &Path) -> Option<PathBuf> {
    (!data_dir.as_os_str().is_empty() && data_dir.is_dir())
        .then(|| data_dir.join(REMOTE_CATALOGUE_CACHE_FILE))
}

/// Resolves the remote catalogue URL and whether it is a loopback test override.
/// Returns `None` in sealed test environments unless `POD_REMOTE_CATALOGUE_URL` is set.
fn configured_url() -> Option<(String, bool)> {
    match std::env::var("POD_REMOTE_CATALOGUE_URL") {
        Ok(raw) if !raw.trim().is_empty() => {
            let parsed = url::Url::parse(raw.trim()).ok()?;
            if parsed.scheme() != "http" || parsed.host_str() != Some("127.0.0.1") {
                return None;
            }
            Some((raw.trim().to_owned(), true))
        }
        _ => {
            if std::env::var_os("CLARP_SEALED").is_some_and(|v| !v.is_empty()) {
                return None;
            }
            Some((DEFAULT_REMOTE_CATALOGUE_URL.to_owned(), false))
        }
    }
}

fn read_disk(path: &Path) -> Option<PersistedCatalogue> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > (catalogue::REMOTE_CATALOGUE_MAX_BYTES + 4096) as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let persisted: PersistedCatalogue = serde_json::from_slice(&bytes).ok()?;
    if persisted.schema_version != REMOTE_CATALOGUE_SCHEMA {
        return None;
    }
    // Re-validate stored JSON strictly so a tampered/corrupt cache is ignored.
    let text = serde_json::to_string(&persisted.catalogue).ok()?;
    catalogue::validate_remote_catalogue(&text)?;
    Some(persisted)
}

fn write_disk(path: &Path, record: &PersistedCatalogue) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else {
        return;
    };
    let Ok(payload) = serde_json::to_vec(record) else {
        return;
    };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".remote-catalogue-cache.{}.{seq}.tmp",
        std::process::id()
    ));
    if std::fs::write(&tmp, payload).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn fetch_and_validate(url: &str, local: bool) -> Option<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!local)
        .max_redirects(if local { 0 } else { 3 })
        .proxy(None)
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header("Accept", "application/json")
        .header("User-Agent", "Pod-Host")
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(catalogue::REMOTE_CATALOGUE_MAX_BYTES as u64)
        .read_to_string()
        .ok()?;
    catalogue::validate_remote_catalogue(&body)
}

struct ResetRefreshing(Arc<RemoteCatalogue>);

impl Drop for ResetRefreshing {
    fn drop(&mut self) {
        self.0.refreshing.store(false, Ordering::Release);
    }
}

impl RemoteCatalogue {
    /// Reads any cached remote catalogue synchronously from memory or disk (zero network I/O).
    pub(crate) fn cached_sync(&self, data_dir: &Path, now_ms: i64) -> Option<LoadedCatalogue> {
        let mut guard = self
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none()
            && let Some(path) = cache_path(data_dir)
            && let Some(disk) = read_disk(&path)
        {
            *guard = Some(disk);
        }
        guard.as_ref().map(|entry| {
            let fresh = now_ms >= entry.fetched_at_ms
                && now_ms - entry.fetched_at_ms < REMOTE_CATALOGUE_TTL_MS;
            LoadedCatalogue {
                value: entry.catalogue.clone(),
                freshness: if fresh { "fresh" } else { "stale" },
            }
        })
    }

    /// Returns the currently cached remote catalogue if present, triggering a deduplicated
    /// non-blocking background refresh when absent or older than 6 hours.
    ///
    /// When an explicit loopback override (`POD_REMOTE_CATALOGUE_URL`) is configured and the
    /// cache is missing or stale, awaits the fast local fetch once so offline tests observe
    /// deterministic results without sleep loops.
    pub(crate) async fn load_or_refresh(
        self: &Arc<Self>,
        data_dir: &Path,
        now_ms: i64,
        on_updated: impl Fn() + Send + 'static,
    ) -> Option<LoadedCatalogue> {
        let dir = data_dir.to_owned();
        let this = Arc::clone(self);
        let current = tokio::task::spawn_blocking(move || this.cached_sync(&dir, now_ms))
            .await
            .ok()
            .flatten();

        let needs_refresh = current
            .as_ref()
            .is_none_or(|loaded| loaded.freshness != "fresh");
        if !needs_refresh {
            return current;
        }
        let Some((url, local)) = configured_url() else {
            return current;
        };

        if local {
            let dir = data_dir.to_owned();
            let this = Arc::clone(self);
            let fetched = tokio::task::spawn_blocking(move || {
                this.refresh_blocking(&url, true, &dir, now_ms)
            })
            .await
            .ok()
            .flatten();
            if fetched.is_some() {
                on_updated();
                return fetched;
            }
            return current;
        }

        self.spawn_background_refresh(url, data_dir.to_owned(), now_ms, on_updated);
        current
    }

    /// Spawns a single-flight non-blocking background refresh against the remote catalogue.
    pub(crate) fn spawn_background_refresh(
        self: &Arc<Self>,
        url: String,
        data_dir: PathBuf,
        now_ms: i64,
        on_updated: impl Fn() + Send + 'static,
    ) {
        if self
            .refreshing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let _reset = ResetRefreshing(Arc::clone(&this));
            let updated = tokio::task::spawn_blocking(move || {
                this.refresh_blocking(&url, false, &data_dir, now_ms)
            })
            .await
            .ok()
            .flatten()
            .is_some();
            if updated {
                on_updated();
            }
        });
    }

    fn refresh_blocking(
        &self,
        url: &str,
        local: bool,
        data_dir: &Path,
        now_ms: i64,
    ) -> Option<LoadedCatalogue> {
        let value = fetch_and_validate(url, local)?;
        let record = PersistedCatalogue {
            schema_version: REMOTE_CATALOGUE_SCHEMA,
            fetched_at_ms: now_ms,
            catalogue: value.clone(),
        };
        if let Some(path) = cache_path(data_dir) {
            write_disk(&path, &record);
        }
        *self
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(record);
        Some(LoadedCatalogue {
            value,
            freshness: "fresh",
        })
    }
}
