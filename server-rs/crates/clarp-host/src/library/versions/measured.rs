//! What a recording or a film says of itself, where its maker does not say it: how long it is, and
//! the chapters that are written into the file.

use clarp_kernel::artifacts::TRANSCRIPT;

use super::*;

/// The id of the published file a payload shows, where it is written as one.
fn file_of(payload: &Map<String, Value>) -> Option<&str> {
    let id = payload.get("url")?.as_str()?.strip_prefix("/media/")?;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    ((1..=180).contains(&id.len()) && id.bytes().all(plain)).then_some(id)
}

/// Fills in what a payload of this kind leaves out, from the file it shows. The rules of the kind
/// check the rest, and count the length of a book whose chapters have files of their own.
pub(in crate::library) async fn measured(
    app: &App,
    member: &Member,
    kind: &str,
    payload: &mut Map<String, Value>,
) {
    if !matches!(kind, "audio" | "video" | "story") {
        return;
    }
    let chapters = payload.get("chapters");
    let needs_chapters = kind == "audio" && chapters.is_none();
    let has_tracks =
        kind == "audio" && chapters.is_some_and(clarp_artifacts::model::chapters_have_tracks);
    let unknown = match payload.get("duration_ms") {
        None | Some(Value::Null) => true,
        Some(length) => length.as_i64() == Some(0) || length.as_u64() == Some(0),
    };
    let needs_length = kind == "story" || (unknown && !has_tracks);
    if !needs_length && !needs_chapters {
        return;
    }
    let family = if kind == "audio" { "audio/" } else { "video/" };
    let view = member.agent.view();
    let asset = file_of(payload).and_then(|id| view.books.media.own(id));
    let asset = asset.filter(|asset| asset.mime_type.to_lowercase().starts_with(family));
    let Some(asset) = asset else {
        return;
    };
    if needs_length
        && let Some(length) = crate::media::probe_duration_ms(app, asset).await
        && length > 0
    {
        payload.insert("duration_ms".to_owned(), json!(length));
    }
    if needs_chapters && let Some(chapters) = crate::media::probe_chapters(app, asset).await {
        payload.insert("chapters".to_owned(), Value::Array(chapters));
    }
}

/// Whether an artifact has a transcript that this change says nothing of. It goes with its
/// recording ([`TRANSCRIPT`]), and whoever changes that is told.
pub(super) fn transcribed(
    member: &Member,
    id: &str,
    data: &Map<String, Value>,
    by: &Author,
) -> bool {
    let view = member.agent.view();
    let book = sides::ground(&view.books.artifacts, id, by);
    let part = data.get("payload_patch").and_then(Value::as_object);
    book.get(id)
        .is_some_and(|current| current.payload.contains_key(TRANSCRIPT))
        && part.is_some_and(|part| !part.contains_key(TRANSCRIPT))
}

/// The same for a change of an artifact that is there. Answers whether it brings another file and
/// says nothing of chapters: those that are kept then are the ones of the file before.
pub(super) async fn fill(
    app: &App,
    member: &Member,
    id: &str,
    data: &mut Map<String, Value>,
    by: &Author,
) -> bool {
    let view = member.agent.view();
    let book = sides::ground(&view.books.artifacts, id, by);
    let Some(current) = book.get(id) else {
        return false;
    };
    if let Some(Value::Object(whole)) = data.get_mut("payload") {
        measured(app, member, &current.kind, whole).await;
        return false;
    }
    let Some(Value::Object(part)) = data.get_mut("payload_patch") else {
        return false;
    };
    let url = part.get("url");
    if url.is_none() || url == current.payload.get("url") {
        return false;
    }
    measured(app, member, &current.kind, part).await;
    current.kind == "audio" && !part.contains_key("chapters")
}
