//! The files artifacts keep in an organization (`GET /v1/media/{media_id}`).

use std::time::Duration;

use clarp_core::org_client::{format_api_error, sha256_hex};
use clarp_core::tr;

use crate::org::OrgHttpClient;

/// The largest file an organization takes.
pub const MAX_MEDIA_BYTES: usize = 50 * 1024 * 1024;
const SILENCE: Duration = Duration::from_secs(30);

/// A file that was found. Its bytes are still on their way, so that one
/// nobody can look at is not fetched just to show what it is.
pub struct OrgMedia {
    /// Without parameters, in lower case.
    pub content_type: String,
    pub size: Option<u64>,
    sum: Option<String>,
    response: reqwest::Response,
}

fn incomplete(why: &dyn std::fmt::Display) -> String {
    eprintln!("Organization: a file did not arrive: {why}");
    // i18n: Organization, a file of a shared artifact did not arrive complete
    tr!("The file couldn’t be fetched. Check your connection and try again.")
}

fn too_large() -> String {
    // i18n: Organization, a file of a shared artifact is over the size limit
    tr!("This file is too large to open here.")
}

impl OrgHttpClient {
    pub async fn media(&self, media_id: &str) -> Result<OrgMedia, String> {
        let opened = tokio::time::timeout(SILENCE, self.open(self.api.media(media_id))).await;
        let response = opened.map_err(|e| incomplete(&e))?.map_err(|e| incomplete(&e))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format_api_error(status.as_u16(), ""));
        }
        let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
        let content_type = header("content-type").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let tag = header("etag").trim_start_matches("W/").trim_matches('"').to_ascii_lowercase();
        let sum = (tag.len() == 64 && tag.bytes().all(|b| b.is_ascii_hexdigit())).then_some(tag);
        Ok(OrgMedia { content_type, size: response.content_length(), sum, response })
    }
}

impl OrgMedia {
    /// The whole file. Half of one, or another one, is an error.
    pub async fn bytes(mut self) -> Result<Vec<u8>, String> {
        let most = MAX_MEDIA_BYTES as u64;
        if self.size.is_some_and(|size| size > most) {
            return Err(too_large());
        }
        let mut bytes = Vec::with_capacity(self.size.unwrap_or(0).min(most) as usize);
        loop {
            let next = tokio::time::timeout(SILENCE, self.response.chunk()).await.map_err(|e| incomplete(&e))?;
            let Some(chunk) = next.map_err(|e| incomplete(&e.without_url()))? else { break };
            if bytes.len() + chunk.len() > MAX_MEDIA_BYTES {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        if self.sum.is_some_and(|sum| sum != sha256_hex(&bytes)) {
            return Err(incomplete(&"the checksum differs"));
        }
        Ok(bytes)
    }
}
