//! Declarative `connectors.toml` auto-sync on boot via `pod-oauth`'s atomic `Apply`.
//!
//! Reads `PodProviderManifest.connector_catalog_url` (or explicit managed config), fetches and
//! validates `connectors.toml`, and reconciles connectors into `pod_oauth::Broker` without
//! exposing raw OAuth tokens to agents.

use std::io::Read as _;
use std::time::Duration;

use pod_oauth::{
    Access, Broker, Config as ConnectorConfig, Error as OAuthError, Identity, Result as OAuthResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

const MAX_CATALOG_BYTES: usize = 512 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

fn default_prune() -> bool {
    true
}

/// Declarative `connectors.toml` schema published by any Pod Provider.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorsCatalogFile {
    #[serde(default = "default_prune")]
    pub prune: bool,
    #[serde(default)]
    pub connectors: Vec<ConnectorConfig>,
}

/// Parses a declarative `connectors.toml` document.
pub fn parse_connectors_toml(raw: &str) -> Result<ConnectorsCatalogFile, String> {
    if raw.len() > MAX_CATALOG_BYTES {
        return Err("connectors.toml exceeds maximum size".into());
    }
    toml::from_str(raw).map_err(|e| format!("invalid connectors.toml: {e}"))
}

/// Validates a connector catalog URL (strict HTTPS, or loopback HTTP only when `allow_loopback`).
pub fn validate_catalog_url(raw: &str, allow_loopback: bool) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("connector_catalog_url must not be empty or contain whitespace".into());
    }
    let url = Url::parse(trimmed).map_err(|e| format!("invalid connector_catalog_url: {e}"))?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("connector_catalog_url must not contain credentials or fragments".into());
    }
    let is_https = url.scheme() == "https";
    let is_loopback_http = allow_loopback
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"));
    if !is_https && !is_loopback_http {
        return Err("connector_catalog_url must use https://".into());
    }
    Ok(url)
}

/// Fetches and validates `connectors.toml` from `url` with bounded read and timeout.
pub fn fetch_connectors_toml(
    raw_url: &str,
    allow_loopback: bool,
) -> Result<ConnectorsCatalogFile, String> {
    let url = validate_catalog_url(raw_url, allow_loopback)?;
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
        .new_agent();
    let response = agent
        .get(url.as_str())
        .call()
        .map_err(|e| format!("failed to fetch connectors.toml from {url}: {e}"))?;
    let mut reader = response
        .into_body()
        .into_reader()
        .take((MAX_CATALOG_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read connectors.toml body: {e}"))?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err("connectors.toml response exceeds maximum size".into());
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "connectors.toml response is not valid UTF-8".to_string())?;
    parse_connectors_toml(&text)
}

/// Internal system actor used exclusively for boot-time declarative `connectors.toml` sync.
/// Never represents an agent; only reconciles catalog metadata via `Apply { connectors, prune }`.
struct BootCatalogSync;

impl Access for BootCatalogSync {
    fn identify(&self, _: &rusqlite::Connection) -> OAuthResult<Identity> {
        Ok(Identity {
            origin: "managed-boot-sync".into(),
            user: "owner".into(),
            manage: true,
            agent: None,
            org: false,
        })
    }

    async fn request(&self, _: &str, _: &str, _: &str, _: &Value) -> OAuthResult<String> {
        Err(OAuthError::Forbidden)
    }

    fn pending(&self, _: &str, _: &str) -> Option<(Value, i64)> {
        None
    }

    fn accepted(&self, _: &str, _: &str) -> bool {
        false
    }
}

/// Atomically reconciles `catalog` into `broker` via `pod-oauth`'s `POST /connectors/apply`
/// (`Apply { connectors, prune }`).
pub fn reconcile_connectors(broker: &Broker, catalog: &ConnectorsCatalogFile) -> OAuthResult<()> {
    let body = json!({
        "connectors": catalog.connectors,
        "prune": catalog.prune,
    });
    let _ = broker.catalog(&BootCatalogSync, "POST", "apply", "", body)?;
    Ok(())
}

/// Runs declarative `connectors.toml` boot sync if a catalog URL is configured on `app.managed`
/// and the Host uses its local enclave `pod-oauth` broker (not Org `MemberHost` forwarding).
pub(crate) fn spawn_boot_sync(app: crate::edge::App) {
    if app.config.org_url.is_some() {
        return;
    }
    let Some(catalog_url) = app.managed.connector_catalog_url() else {
        return;
    };
    let allow_loopback = app.config.listen.ip().is_loopback()
        && std::env::var("POD_CONNECTOR_TEST_LOOPBACK").as_deref() == Ok("1");
    tokio::spawn(async move {
        let fetched = tokio::task::spawn_blocking(move || {
            fetch_connectors_toml(&catalog_url, allow_loopback)
        })
        .await;
        match fetched {
            Ok(Ok(catalog)) => match crate::oauth_connectors::broker(&app) {
                Ok(broker) => match reconcile_connectors(broker, &catalog) {
                    Ok(()) => {
                        eprintln!(
                            "clarp-host: synced {} declarative connectors (prune={})",
                            catalog.connectors.len(),
                            catalog.prune
                        );
                    }
                    Err(e) => {
                        eprintln!("clarp-host: connectors.toml reconciliation failed: {e:?}");
                    }
                },
                Err(e) => {
                    eprintln!("clarp-host: connectors.toml sync skipped (broker error): {e:?}");
                }
            },
            Ok(Err(e)) => {
                eprintln!("clarp-host: connectors.toml boot sync failed: {e}");
            }
            Err(e) => {
                eprintln!("clarp-host: connectors.toml boot sync task panicked: {e}");
            }
        }
    });
}
