//! A new file in an artifact that has one: a recording, a film, a picture or a document that was
//! made again.
//!
//! The artifact stays what it is, with its id, its links and its place in the chat. What was said
//! of the file before is no word about the new one: its type, its name and its size are read off
//! the new file, its length is the one that was measured of it, the transcript of the old one goes
//! with it, and its chapters are kept only where they fit into the new one.
//!
//! A book whose chapters each have a file of their own names the first of them as its file too, for
//! clients that know no chapters. When the chapters get new files, it goes on naming the first.

use clarp_artifacts::model::chapters_have_tracks;
use serde_json::{Map, Value, json};

use crate::media::MediaBook;

use super::chapters::bad;
use super::{Artifact, Refused};

/// How many chapters a refusal names.
const NAMED: usize = 10;
/// What is said in a recording or a film, in a field of its payload.
pub const TRANSCRIPT: &str = "transcript";

/// The id of the published file a payload shows.
fn file_of(payload: &Map<String, Value>) -> Option<&str> {
    payload.get("url")?.as_str()?.strip_prefix("/media/")
}

/// The files of the chapters, in the order they play in, wherever they stand in a tree.
fn tracks<'a>(chapters: Option<&'a Value>, found: &mut Vec<&'a str>) {
    for chapter in chapters.and_then(Value::as_array).into_iter().flatten() {
        let url = chapter.get("url").and_then(Value::as_str);
        found.extend(url.filter(|url| !url.is_empty()));
        tracks(chapter.get("children"), found);
    }
}

fn tracks_of(payload: &Map<String, Value>) -> Vec<&str> {
    let mut found = Vec::new();
    tracks(payload.get("chapters"), &mut found);
    found
}

/// What a story calls media of this type.
fn story_media(mime: &str) -> Option<&'static str> {
    match mime {
        "image/gif" => Some("gif"),
        _ if mime.starts_with("video/") => Some("video"),
        _ if mime.starts_with("image/") => Some("image"),
        _ => None,
    }
}

/// Makes `payload` one of its new file, where a change brought one. `given` is what the change
/// itself says: that is kept as it is.
pub(super) fn settle(
    current: &Artifact,
    payload: &mut Map<String, Value>,
    given: &Map<String, Value>,
    published: &MediaBook,
) -> Result<(), Refused> {
    let old = |key: &str| current.payload.contains_key(key) && !given.contains_key(key);
    let (was, now) = (tracks_of(&current.payload), tracks_of(payload));
    let named = current.payload.get("url").and_then(Value::as_str);
    let new_tracks = was != now;
    let first = now.first().filter(|_| named == was.first().copied());
    let first = first.map(|first| json!(first));
    if new_tracks && old("duration_ms") {
        payload.remove("duration_ms");
    }
    if let Some(first) = first.filter(|_| new_tracks && old("url")) {
        payload.insert("url".to_owned(), first);
    }
    let new_file = payload.get("url") != current.payload.get("url");
    // Whoever reads that takes it for what is said in this one.
    if (new_tracks || new_file) && old(TRANSCRIPT) {
        payload.remove(TRANSCRIPT);
    }
    if !new_file {
        return Ok(());
    }
    // One that is not here is refused by the rules of its kind, in their words.
    let Some(asset) = file_of(payload).and_then(|id| published.own(id)) else {
        return Ok(());
    };
    for (key, value) in [
        ("mime_type", json!(asset.mime_type)),
        ("file_name", json!(asset.source_name)),
        ("size_bytes", json!(asset.bytes)),
    ] {
        if old(key) {
            payload.insert(key.to_owned(), value);
        }
    }
    if current.kind == "story"
        && !given.contains_key("metadata")
        && let Some(kind) = story_media(&asset.mime_type)
        && let Some(Value::Object(metadata)) = payload.get_mut("metadata")
    {
        metadata.insert("media_kind".to_owned(), json!(kind));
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
        .map(|row| {
            row.get("title")
                .and_then(Value::as_str)
                .unwrap_or("untitled")
        })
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

    /// A book of two chapters with files of their own, as it is kept, and its agent's files.
    fn book() -> (Artifact, MediaBook) {
        let mut published = MediaBook::new();
        for (id, bytes) in [("a1", 1), ("a2", 2), ("b1", 3), ("b2", 4)] {
            let asset = json!({
                "asset_id": id, "session": "ada", "source_name": format!("{id}.mp3"),
                "sha256": format!("{bytes:064x}"), "extension": ".mp3", "mime_type": "audio/mpeg",
                "bytes": bytes, "width": null, "height": null, "caption": "", "created_by": "",
                "created_at": 1
            });
            published.apply(&serde_json::from_value(asset).unwrap());
        }
        let book = json!({
            "artifact_id": "book", "agent_id": "a1", "session": "ada", "type": "audio",
            "title": "Book", "summary": "", "status": "ready", "reference_id": "",
            "created_at": 1, "updated_at": 1,
            "payload": {
                "url": "/media/a1", "mime_type": "audio/mpeg", "file_name": "a1.mp3",
                "duration_ms": 3_000, "chapters": [
                    {"title": "One", "start_ms": 0, "duration_ms": 1_000, "url": "/media/a1"},
                    {"title": "Two", "start_ms": 0, "duration_ms": 2_000, "url": "/media/a2"}
                ]
            }
        });
        (serde_json::from_value(book).unwrap(), published)
    }

    #[test]
    fn a_story_says_what_its_new_media_is() {
        let (book, mut published) = book();
        let film = json!({
            "asset_id": "film", "session": "ada", "source_name": "film.mp4", "extension": ".mp4",
            "sha256": "00", "mime_type": "video/mp4", "bytes": 9, "width": null, "height": null,
            "caption": "", "created_by": "", "created_at": 2
        });
        published.apply(&serde_json::from_value(film).unwrap());
        let story = Artifact {
            kind: "story".to_owned(),
            payload: payload(json!({
                "url": "/media/a1", "asset_id": "a1", "mime_type": "image/png",
                "metadata": {"media_kind": "image", "part_index": 1}
            })),
            ..book
        };
        let next = after(&story, &published, json!({ "url": "/media/film" }));
        assert_eq!(
            next["metadata"],
            json!({"media_kind": "video", "part_index": 1})
        );
        assert_eq!(
            (&next["asset_id"], &next["mime_type"]),
            (&json!("film"), &json!("video/mp4"))
        );
    }

    fn after(book: &Artifact, published: &MediaBook, given: Value) -> Map<String, Value> {
        let given = payload(given);
        let mut next = book.payload.clone();
        next.extend(given.clone());
        settle(book, &mut next, &given, published).unwrap();
        next
    }

    #[test]
    fn a_book_goes_on_naming_the_file_of_its_first_chapter() {
        let (book, published) = book();
        let part = |id: &str| {
            json!({"title": id, "start_ms": 0, "duration_ms": 9_000,
                                     "url": format!("/media/{id}")})
        };
        let next = after(
            &book,
            &published,
            json!({ "chapters": [part("b1"), part("b2")] }),
        );
        assert_eq!(next["url"], "/media/b1");
        assert_eq!(
            (&next["file_name"], &next["mime_type"]),
            (&json!("b1.mp3"), &json!("audio/mpeg"))
        );
        assert_eq!(next.get("duration_ms"), None, "its length is counted anew");
        // In a tree the first one that plays is the first.
        let act = json!([{ "title": "Act I", "children": [part("b2"), part("a2")] }]);
        assert_eq!(
            after(&book, &published, json!({ "chapters": act }))["url"],
            "/media/b2"
        );
        // Only a later chapter is new: the book's own file stays, its length does not.
        let next = after(
            &book,
            &published,
            json!({ "chapters": [part("a1"), part("b2")] }),
        );
        assert_eq!(
            (&next["url"], next.get("duration_ms")),
            (&json!("/media/a1"), None)
        );
        // Another title is no new file.
        let mut named = book.payload["chapters"].clone();
        named[0]["title"] = json!("First");
        let next = after(&book, &published, json!({ "chapters": named }));
        assert_eq!(next["duration_ms"], 3_000);
        // What the change says itself is kept.
        let given = json!({ "chapters": [part("b1")], "url": "/media/b2", "duration_ms": 7 });
        let next = after(&book, &published, given);
        assert_eq!(
            (&next["url"], &next["duration_ms"]),
            (&json!("/media/b2"), &json!(7))
        );
    }

    #[test]
    fn what_was_said_in_the_old_recording_is_not_said_in_the_new_one() {
        let (mut book, published) = book();
        book.payload
            .insert(TRANSCRIPT.to_owned(), json!("We meet on Friday."));
        let part = |id: &str| {
            json!({"title": id, "start_ms": 0, "duration_ms": 9_000,
                                     "url": format!("/media/{id}")})
        };
        let said = |given: Value| after(&book, &published, given).get(TRANSCRIPT).cloned();
        assert_eq!(said(json!({ "chapters": [part("a1"), part("b2")] })), None);
        assert_eq!(
            said(json!({ "url": "/media/b1", "chapters": [part("a1"), part("a2")] })),
            None
        );
        let new =
            json!({ "url": "/media/b1", "chapters": [part("b1")], "transcript": "On Monday." });
        assert_eq!(said(new), Some(json!("On Monday.")));
        // Its cover and its author are no other recording.
        let same = json!({ "thumbnail_url": "/media/a2", "author": "Ada" });
        assert_eq!(said(same), Some(json!("We meet on Friday.")));
    }
}
