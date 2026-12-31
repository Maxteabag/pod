//! A new file in an artifact that has one: a recording, a film, a picture or a document that was
//! made again.
//!
//! The artifact stays what it is, with its id, its links and its place in the chat. What was said
//! of the file before is no word about the new one: its type, its name and its size are read off
//! the new file, its length is the one that was measured of it, and the chapters of the old one are
//! kept only where they fit into it.

use clarp_artifacts::model::chapters_have_tracks;
use serde_json::{Map, Value, json};

use crate::media::MediaBook;

use super::chapters::bad;
use super::{Artifact, Refused};

/// How many chapters a refusal names.
const NAMED: usize = 10;

/// The id of the published file a payload shows.
fn file_of(payload: &Map<String, Value>) -> Option<&str> {
    payload.get("url")?.as_str()?.strip_prefix("/media/")
}

/// Makes `payload` one of its new file, where a change brought one. `given` is what the change
/// itself says: that is kept as it is.
pub(super) fn settle(
    current: &Artifact,
    payload: &mut Map<String, Value>,
    given: &Map<String, Value>,
    published: &MediaBook,
) -> Result<(), Refused> {
    if payload.get("url") == current.payload.get("url") {
        return Ok(());
    }
    // One that is not here is refused by the rules of its kind, in their words.
    let Some(asset) = file_of(payload).and_then(|id| published.own(id)) else {
        return Ok(());
    };
    let old = |key: &str| current.payload.contains_key(key) && !given.contains_key(key);
    for (key, value) in [
        ("mime_type", json!(asset.mime_type)),
        ("file_name", json!(asset.source_name)),
        ("size_bytes", json!(asset.bytes)),
    ] {
        if old(key) {
            payload.insert(key.to_owned(), value);
        }
    }
    let was = file_of(&current.payload);
    if old("asset_id") && was.is_some() && payload.get("asset_id").and_then(Value::as_str) == was {
        payload.insert("asset_id".to_owned(), json!(asset.asset_id));
    }
    if old("duration_ms") {
        payload.remove("duration_ms");
    }
    if given.contains_key("chapters") {
        return Ok(());
    }
    fit(payload)
}

/// Refuses to keep the chapters of the file before where they cannot be the new one's.
fn fit(payload: &Map<String, Value>) -> Result<(), Refused> {
    let Some(chapters) = payload.get("chapters") else {
        return Ok(());
    };
    let rows = chapters.as_array().map_or(&[][..], Vec::as_slice);
    if rows.is_empty() {
        return Ok(());
    }
    if chapters_have_tracks(chapters) {
        return Err(bad(
            "every chapter of this recording has a file of its own: publish the new file with its \
             own chapters",
        ));
    }
    let length = payload.get("duration_ms").and_then(Value::as_i64);
    let Some(length) = length.filter(|length| *length > 0) else {
        return Err(bad(
            "the length of the new file is not known, so the chapters of the one before it cannot \
             be kept: publish it with its own chapters",
        ));
    };
    let past: Vec<&str> = rows
        .iter()
        .filter(|row| {
            let at = |key: &str| row.get(key).and_then(Value::as_i64).unwrap_or(0);
            at("start_ms") >= length || at("end_ms") > length
        })
        .map(|row| row.get("title").and_then(Value::as_str).unwrap_or("untitled"))
        .collect();
    if past.is_empty() {
        return Ok(());
    }
    let named = past.iter().take(NAMED).copied().collect::<Vec<_>>();
    let more = past.len() - named.len();
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Err(bad(format!(
        "chapters past the end of the new file ({length} ms): {}{more}. Publish it with its own \
         chapters",
        named.join(", ")
    )))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn payload(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn chapters_of_the_old_file_are_kept_only_where_they_fit() {
        let chapters = json!([
            {"title": "One", "start_ms": 0, "end_ms": 5_000},
            {"title": "Two", "start_ms": 5_000, "end_ms": 9_000},
            {"title": "Outro", "start_ms": 9_000}
        ]);
        let with = |length: Value| payload(json!({ "duration_ms": length, "chapters": chapters }));
        assert_eq!(fit(&with(json!(9_001))), Ok(()));
        let why = fit(&with(json!(8_000))).unwrap_err().message;
        assert!(why.contains("Two, Outro") && !why.contains("One"), "{why}");
        let why = fit(&with(Value::Null)).unwrap_err().message;
        assert!(why.contains("length of the new file is not known"), "{why}");
        let tracks = payload(json!({"duration_ms": 90_000, "chapters": [
            {"title": "One", "start_ms": 0, "url": "/media/one"},
            {"title": "Two", "start_ms": 0, "url": "/media/two"}
        ]}));
        let why = fit(&tracks).unwrap_err().message;
        assert!(why.contains("a file of its own"), "{why}");
        // A long book names the first of them.
        let many: Vec<Value> = (0..30)
            .map(|at| json!({"title": format!("C{at}"), "start_ms": at * 1_000}))
            .collect();
        let why = fit(&payload(json!({ "duration_ms": 1_000, "chapters": many })))
            .unwrap_err()
            .message;
        assert!(why.contains("C10 and 19 more"), "{why}");
        assert_eq!(fit(&payload(json!({}))), Ok(()));
        assert_eq!(fit(&payload(json!({ "chapters": [] }))), Ok(()));
    }
}
