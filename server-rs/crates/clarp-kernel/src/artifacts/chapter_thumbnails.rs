//! The picture a chapter or a heading of a recording may have (`thumbnail_url`): an HTTPS URL,
//! as the cover of the whole artifact may be, or an image its agent published.

use clarp_artifacts::model::AUDIO_SECTIONS;
use serde_json::{Map, Value};

use crate::media::{MediaBook, is_image};

use super::chapters::bad;
use super::validate::safe_url;
use super::{Refused, Why};

pub(super) const FIELD: &str = "thumbnail_url";

/// The picture of the row that was sent at `path`; none where it is left out, null or empty.
pub(super) fn of(
    fields: &Map<String, Value>,
    path: &str,
    published: &MediaBook,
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
        // One that came along with an agent that moved here is shown like its own.
        let image = url
            .strip_prefix("/media/")
            .and_then(|id| published.get(id))
            .is_some_and(|asset| is_image(&asset.mime_type));
        if !image {
            return Err(bad(format!(
                "payload {path}.{FIELD} must name an image this agent published"
            )));
        }
    }
    Ok(Some(url.to_owned()))
}

/// Takes away the pictures that did not come along with a book that moved here: the book keeps
/// its chapters without them.
pub(super) fn drop_lost(payload: &mut Map<String, Value>, published: &MediaBook) {
    for list in ["chapters", AUDIO_SECTIONS] {
        let rows = payload.get_mut(list).and_then(Value::as_array_mut);
        for row in rows.into_iter().flatten().filter_map(Value::as_object_mut) {
            if of(row, list, published).is_err() {
                row.remove(FIELD);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_book_that_moved_keeps_its_chapters_without_a_picture_that_did_not_come() {
        let mut payload = json!({
            "chapters": [
                {"title": "One", "start_ms": 0, "thumbnail_url": "/media/gone"},
                {"title": "Two", "start_ms": 1, "thumbnail_url": "https://example.org/two.png"}
            ],
            "chapter_sections": [
                {"title": "Act I", "first_chapter_index": 0, "thumbnail_url": "/media/gone"}
            ]
        });
        drop_lost(payload.as_object_mut().unwrap(), &MediaBook::default());
        assert_eq!(
            payload,
            json!({
                "chapters": [
                    {"title": "One", "start_ms": 0},
                    {"title": "Two", "start_ms": 1, "thumbnail_url": "https://example.org/two.png"}
                ],
                "chapter_sections": [{"title": "Act I", "first_chapter_index": 0}]
            })
        );
    }
}
