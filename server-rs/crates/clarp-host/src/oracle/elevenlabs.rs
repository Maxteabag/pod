//! Thin Host transport adapter for ElevenLabs Realtime.
//!
//! All protocol state transitions, tool schemas, and client-secret payload/URL construction live
//! in [`clarp_oracle::elevenlabs`] and [`clarp_oracle::voice`]. This module only handles HTTP
//! ticket minting and WebSocket dialing.

use std::time::Duration;

use clarp_oracle::{build_elevenlabs_client_secret_body, derive_elevenlabs_urls};
use serde_json::Value;

use super::upstream::Failure;
use crate::calls::{Voice, dial_at};

const OPENS_WITHIN: Duration = Duration::from_secs(20);

/// Both requests go to the same provider or to the same loopback stand-in.
pub(super) async fn connect(
    base: &str,
    key: String,
    model: &str,
    voice: &str,
    direct: bool,
    transcription_language: Option<&str>,
) -> Result<(Voice, String), Failure> {
    let urls = derive_elevenlabs_urls(base)
        .ok_or_else(|| Failure::new("Invalid client ticket endpoint"))?;
    let body = build_elevenlabs_client_secret_body(model, voice, direct, transcription_language);
    let mint = urls.mint_url;
    let ticket = tokio::task::spawn_blocking(move || {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(OPENS_WITHIN))
            .build();
        let agent: ureq::Agent = config.into();
        let mut response = agent
            .post(&mint)
            .header("xi-api-key", &key)
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|error| match error {
                ureq::Error::StatusCode(code) => Failure::http("Client ticket request", code),
                _ => Failure::new("Client ticket request failed"),
            })?;
        let minted: Value = response
            .body_mut()
            .read_json()
            .map_err(|_| Failure::new("Invalid client ticket response"))?;
        minted["value"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Failure::new("Missing client ticket in response"))
    })
    .await
    .map_err(|_| Failure::new("Client ticket task failed"))??;
    let socket = dial_at(&urls.socket_url, &ticket)
        .await
        .map_err(Failure::upgrade)?;
    Ok((socket, ticket))
}
