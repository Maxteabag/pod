//! Unified Pod Provider HTTP discovery (`/.well-known/pod-provider.json`),
//! billing balance (`GET /v1/billing/balance`), and attested device-key status
//! (`GET /e2e/device-key`).

use std::time::Duration;

use clarp_core::provider::{
    MAX_MANIFEST_BYTES, PodProviderManifest, ProviderBalance, discovery_url_for,
    validate_strict_https,
};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::Value;
use url::Url;

use super::ApiClient;

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BALANCE_BYTES: usize = 256 * 1024;

impl ApiClient {
    /// Reads non-secret device-held vault key status (`GET /e2e/device-key`).
    /// Over plaintext HTTP, a Managed Host rejects this with 403 `e2e_tunnel_required`;
    /// over an attested `/e2e/tunnel`, it returns `DeviceKeyStatus`.
    pub fn get_device_key_status(&self, tag: &str) {
        self.get_fresh_with_timeout(tag, "/e2e/device-key", TIMEOUT);
    }
}

fn no_redirect_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(crate::USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| format!("http client: {e}"))
}

async fn read_bounded(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        return Err("response exceeds size limit".into());
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read error: {e}"))? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("response exceeds size limit".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Discovers and validates `<provider_base_url>/.well-known/pod-provider.json`.
pub async fn discover_manifest(provider_base_url: &str) -> Result<PodProviderManifest, String> {
    let url = discovery_url_for(provider_base_url)
        .ok_or_else(|| "Provider URL must be a valid https:// (or localhost) origin".to_string())?;
    let client = no_redirect_client()?;
    let resp = client
        .get(url)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("provider discovery failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("provider discovery failed with status {}", resp.status().as_u16()));
    }
    let bytes = read_bounded(resp, MAX_MANIFEST_BYTES).await?;
    let text = String::from_utf8(bytes).map_err(|_| "manifest is not valid UTF-8".to_string())?;
    PodProviderManifest::parse_str(&text).map_err(|e| format!("invalid provider manifest: {e}"))
}

/// Fetches the current user/seat credit balance and recent usage receipts from
/// `<control_plane_url>/v1/billing/balance`.
pub async fn fetch_balance(
    control_plane_url: &str,
    bearer: &str,
) -> Result<ProviderBalance, String> {
    if bearer.trim().is_empty() {
        return Err("missing provider bearer token".into());
    }
    let base = validate_strict_https(control_plane_url)
        .or_else(|_| {
            // Allow loopback HTTP in local Docker development tests.
            let parsed = Url::parse(control_plane_url.trim())
                .map_err(|_| "invalid control_plane_url".to_string())?;
            if parsed.scheme() == "http"
                && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1"))
            {
                Ok(parsed)
            } else {
                Err("control_plane_url must use https://".to_string())
            }
        })
        .map_err(|e| e.to_string())?;
    let mut url = base;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "control_plane_url cannot be a base".to_string())?;
        segments.pop_if_empty();
        segments.extend(["v1", "billing", "balance"]);
    }
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let auth = HeaderValue::from_str(&format!("Bearer {}", bearer.trim()))
        .map_err(|_| "invalid bearer token".to_string())?;
    headers.insert(AUTHORIZATION, auth);

    let client = no_redirect_client()?;
    let resp = client
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("balance request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("balance request failed with status {}", resp.status().as_u16()));
    }
    let bytes = read_bounded(resp, MAX_BALANCE_BYTES).await?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid balance JSON: {e}"))?;
    ProviderBalance::from_json(&value).ok_or_else(|| "missing balance_micros field".to_string())
}
