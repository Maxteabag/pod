//! Thin Host transport adapter for ElevenLabs Realtime.
//!
//! All protocol state transitions, tool schemas, and client-secret payload/URL construction live
//! in [`clarp_oracle::elevenlabs`] and [`clarp_oracle::voice`]. This module only handles HTTP
//! ticket minting and WebSocket dialing.

use std::time::Duration;

use clarp_oracle::{build_elevenlabs_client_secret_body, derive_elevenlabs_urls};
use serde_json::Value;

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
) -> Option<Voice> {
    let Some(urls) = derive_elevenlabs_urls(base) else {
        eprintln!("clarp-host: elevenlabs realtime: invalid base URL scheme: {base:?}");
        return None;
    };
    let body = build_elevenlabs_client_secret_body(model, voice, direct, transcription_language);
    let mint = urls.mint_url;
    let ticket = match tokio::task::spawn_blocking(move || {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(OPENS_WITHIN))
            .build();
        let agent: ureq::Agent = config.into();
        let mut response = match agent
            .post(&mint)
            .header("xi-api-key", &key)
            .header("Content-Type", "application/json")
            .send(body.to_string())
        {
            Ok(response) => response,
            Err(why) => {
                eprintln!("clarp-host: elevenlabs realtime client_secrets HTTP error: {why}");
                return None;
            }
        };
        let minted: Value = match response.body_mut().read_json() {
            Ok(minted) => minted,
            Err(why) => {
                eprintln!("clarp-host: elevenlabs realtime client_secrets JSON parse error: {why}");
                return None;
            }
        };
        match minted["value"].as_str().filter(|value| !value.is_empty()) {
            Some(value) => Some(value.to_owned()),
            None => {
                eprintln!(
                    "clarp-host: elevenlabs realtime client_secrets response missing non-empty 'value' field"
                );
                None
            }
        }
    })
    .await
    {
        Ok(Some(ticket)) => ticket,
        Ok(None) => return None,
        Err(why) => {
            eprintln!("clarp-host: elevenlabs realtime client_secrets task failed: {why}");
            return None;
        }
    };
    dial_at(&urls.socket_url, &ticket).await
}
