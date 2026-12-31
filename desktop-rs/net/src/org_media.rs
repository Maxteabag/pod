//! The files artifacts keep in an organization (`GET /v1/media/{media_id}`).

use std::time::Duration;

use clarp_core::org_client::{format_api_error, sha256_hex};
use clarp_core::tr;

use crate::MediaReadError;
use crate::org::OrgHttpClient;

/// The largest file an organization takes that doesn't say otherwise.
pub const MAX_MEDIA_BYTES: usize = 50 * 1024 * 1024;
const SILENCE: Duration = Duration::from_secs(30);

/// Why a file cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgMediaError {
    /// It did not arrive complete, and may when it is asked for again.
    Incomplete,
    /// The organization doesn't give it out.
    Refused(u16),
    /// Nobody can say whether it is the file that was shared.
    Unproven,
    TooLarge,
}

impl OrgMediaError {
    pub fn sentence(self) -> String {
        match self {
            // i18n: Organization, a file of a shared artifact did not arrive complete
            Self::Incomplete => tr!("The file couldn’t be fetched. Check your connection and try again."),
            Self::Refused(status) => format_api_error(status, ""),
            // i18n: Organization, a file of a shared artifact came without the checksum that tells whether it is the one that was shared
            Self::Unproven => tr!("Pod can’t check that this is the file that was shared, so it isn’t opened."),
            // i18n: Organization, a file of a shared artifact is over the size limit
            Self::TooLarge => tr!("This file is too large to open here."),
        }
    }
}

impl From<OrgMediaError> for MediaReadError {
    fn from(why: OrgMediaError) -> Self {
        match why {
            OrgMediaError::Incomplete => Self::Interrupted(why.sentence()),
            _ => Self::Rejected(why.sentence()),
        }
    }
}

/// A file that was found. Its bytes are still on their way, so that one
/// nobody can look at is not fetched just to show what it is.
pub struct OrgMedia {
    /// Without parameters, in lower case.
    pub content_type: String,
    pub size: Option<u64>,
    sum: String,
    response: reqwest::Response,
}

fn incomplete(why: &dyn std::fmt::Display) -> OrgMediaError {
    eprintln!("Organization: a file did not arrive: {why}");
    OrgMediaError::Incomplete
}

/// The checksum that an entity tag of an organization is made of.
pub(crate) fn checksum(tag: &str) -> Option<String> {
    let sum = tag.trim_start_matches("W/").trim_matches('"').to_ascii_lowercase();
    (sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sum)
}

impl OrgHttpClient {
    /// Finds a file. One without a checksum is refused before it is read:
    /// nobody could say whether it is the one that was shared.
    pub async fn media(&self, media_id: &str) -> Result<OrgMedia, OrgMediaError> {
        let opened = tokio::time::timeout(SILENCE, self.open(self.api.media(media_id))).await;
        let response = opened.map_err(|e| incomplete(&e))?.map_err(|e| incomplete(&e))?;
        match response.status().as_u16() {
            200..300 => {}
            status @ (408 | 502..=504) => return Err(incomplete(&status)),
            status => return Err(OrgMediaError::Refused(status)),
        }
        let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
        let content_type = header("content-type").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let Some(sum) = checksum(header("etag")) else {
            eprintln!("Organization: a file came without its checksum");
            return Err(OrgMediaError::Unproven);
        };
        Ok(OrgMedia { content_type, size: response.content_length(), sum, response })
    }
}

impl OrgMedia {
    /// The checksum of the file that was shared.
    pub(crate) fn sum(&self) -> &str {
        &self.sum
    }

    /// The whole file. Half of one, or another one, is an error.
    pub async fn bytes(self) -> Result<Vec<u8>, OrgMediaError> {
        self.read(MAX_MEDIA_BYTES as u64, |_| {}).await
    }

    /// The whole file, of `most` bytes. `told` hears how many are here.
    pub(crate) async fn read(mut self, most: u64, told: impl Fn(u64)) -> Result<Vec<u8>, OrgMediaError> {
        if self.size.is_some_and(|size| size > most) {
            return Err(OrgMediaError::TooLarge);
        }
        let mut bytes = Vec::with_capacity(self.size.unwrap_or(0).min(most) as usize);
        loop {
            let next = tokio::time::timeout(SILENCE, self.response.chunk()).await.map_err(|e| incomplete(&e))?;
            let Some(chunk) = next.map_err(|e| incomplete(&e.without_url()))? else { break };
            if (bytes.len() + chunk.len()) as u64 > most {
                return Err(OrgMediaError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
            told(bytes.len() as u64);
        }
        if self.sum != sha256_hex(&bytes) {
            return Err(incomplete(&"the checksum differs"));
        }
        Ok(bytes)
    }
}
