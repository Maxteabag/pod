//! npm registry latest-version queries for managed CLI toolchains (`@anthropic-ai/claude-code`,
//! `@openai/codex`), with a 1-hour in-memory cache and loopback override for offline tests.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Mutex;

use super::ManagedTool;
use super::semver::{SemVer, is_safe_version_label};

const REGISTRY_DEFAULT: &str = "https://registry.npmjs.org";
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_LIMIT: u64 = 256 * 1024;

#[derive(Default)]
pub(super) struct RegistryCache {
    cached: Mutex<HashMap<&'static str, (Instant, Option<String>)>>,
}

/// Returns `(registry_base_url, is_local_override)` or `None` when network access is disabled
/// in sealed test mode without an explicit loopback override.
pub(super) fn registry_base() -> Option<(String, bool)> {
    match std::env::var("POD_NPM_REGISTRY_BASE_URL") {
        Ok(raw) if !raw.trim().is_empty() => {
            let parsed = url::Url::parse(raw.trim()).ok()?;
            if parsed.scheme() != "http" || parsed.host_str() != Some("127.0.0.1") {
                return None;
            }
            Some((raw.trim().trim_end_matches('/').to_owned(), true))
        }
        _ => {
            if std::env::var_os("CLARP_SEALED").is_some_and(|v| !v.is_empty()) {
                return None;
            }
            Some((REGISTRY_DEFAULT.to_owned(), false))
        }
    }
}

/// Returns the explicit loopback registry override URL if set (passed to `npm install --registry`).
pub(super) fn local_registry_override() -> Option<String> {
    registry_base().and_then(|(base, local)| local.then_some(base))
}

fn fetch_latest_sync(package: &str) -> Option<String> {
    let (base, local) = registry_base()?;
    let url = format!("{base}/{package}/latest");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!local)
        .max_redirects(if local { 0 } else { 3 })
        .proxy(None)
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .get(url.as_str())
        .header("Accept", "application/json")
        .header("User-Agent", "Pod-Host")
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let payload: Value = response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT)
        .read_json()
        .ok()?;
    let version = payload["version"].as_str()?.trim();
    if !is_safe_version_label(version) {
        return None;
    }
    SemVer::parse(version).map(|v| v.canonical())
}

impl RegistryCache {
    pub(super) async fn latest(&self, tool: ManagedTool, force: bool) -> Option<String> {
        let key = tool.id();
        {
            let guard = self.cached.lock().await;
            if let Some((at, version)) = guard.get(key)
                && !force
                && version.is_some()
                && at.elapsed() < CACHE_TTL
            {
                return version.clone();
            }
        }
        let package = tool.package();
        let fetched = tokio::time::timeout(
            Duration::from_secs(8),
            tokio::task::spawn_blocking(move || fetch_latest_sync(package)),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        let mut guard = self.cached.lock().await;
        guard.insert(key, (Instant::now(), fetched.clone()));
        fetched
    }
}
