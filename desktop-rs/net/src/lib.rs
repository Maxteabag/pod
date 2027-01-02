//! Network clients for the Clarp Host: tagged JSON/bytes requests, the
//! single `/events` stream, and the desktop keyring that holds device tokens. Results go to a caller-supplied sink so the Qt
//! layer can queue them onto its own thread; nothing here depends on Qt.

mod api;
pub mod by_agent;
pub mod control;
pub mod control_voice;
pub use api::modules;
pub use api::pulse_lab;
pub use api::provider;
pub use api::{HostRefusal, HostUpdateStart, HostUpdateStatus, OwnHost, connectors};
pub mod credentials;
pub mod device;
pub mod history;
pub mod live_transcribe;
mod media;
pub mod org;
mod org_access;
mod org_calls;
pub mod org_console;
pub mod org_credentials;
mod org_enterprise;
mod org_events;
pub mod org_goodbyes;
mod org_line;
pub mod org_media;
pub mod org_people;
mod org_speaker;
pub use org_enterprise::unconfirmed as edge_unconfirmed;
pub mod pairing;
pub mod probe;
pub mod sharing;
mod sse;
pub mod rfb;
pub mod terminal;
pub mod uploads;

pub use api::{Upload, ApiClient, ApiReply, MediaRange, MediaReadError, MEDIA_READ_TIMEOUT, CLIENT_HEADER, ReplyScope, TRAFFIC_ROUTES, Traffic, client_header, descriptor_exhausted};
pub use media::{KeptFiles, MediaClient};
pub use sse::{HEALTHY_STREAM_UPTIME, SseClient, SseSignal, should_reset_backoff};

pub const USER_AGENT: &str = "ClarpNativeDesktop/0.1";

/// Fetches a public `https://` asset (without sending any Host credentials),
/// capped at `max_bytes`. Rejects non-HTTPS URLs and URLs with embedded credentials.
pub async fn fetch_public_https_bytes(raw_url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let parsed = url::Url::parse(raw_url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if parsed.scheme() != "https"
        || !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("only public https:// URLs are allowed".to_owned());
    }
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let mut resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the server answered with status {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        return Err("asset exceeds size limit".to_owned());
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read error: {e}"))? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("asset exceeds size limit".to_owned());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
