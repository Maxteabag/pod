//! The picture a chapter or a heading of a recording may have (`thumbnail_url`): an HTTPS URL,
//! as the cover of the whole artifact may be, or an image its agent published.

use serde_json::{Map, Value};

use crate::media::is_image;

use super::chapters::{Files, bad};
use super::validate::{is_named, media_id, safe_url};
use super::{Refused, Why};

pub(super) const FIELD: &str = "thumbnail_url";

/// The picture of the row that was sent at `path`; none where it is left out, null or empty.
pub(super) fn of(
    fields: &Map<String, Value>,
    path: &str,
    files: Files<'_>,
) -> Result<Option<String>, Refused> {
    let url = match fields.get(FIELD) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(url)) => url.trim(),
        Some(_) => return Err(bad(format!("payload {path}.{FIELD} must be a string"))),
    };
    if url.is_empty() {
        return Ok(None);
    }
    safe_url(url, &format!("{path}.{FIELD}"), true).map_err(|why| Refused {
        why: Why::BadRequest,
        ..why
    })?;
    if url.starts_with('/') {
        let image = match files {
            _ if files.has(url) => true,
            // One that came along with an agent that moved here is shown like its own.
            Files::Published(published) | Files::Kept(published, _) => media_id(url)
                .and_then(|id| published.get(id))
                .is_some_and(|asset| is_image(&asset.mime_type)),
            Files::Named => is_named(url),
        };
        if !image {
            return Err(bad(format!(
                "payload {path}.{FIELD} must name an image this agent published"
            )));
        }
    }
    Ok(Some(url.to_owned()))
}
