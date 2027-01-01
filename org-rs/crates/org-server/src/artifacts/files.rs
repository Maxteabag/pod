//! The files that an artifact shows: the one beside its text, and those that its text and its
//! payload name. They open to whoever reads the artifact, for as long as they do.
use super::Artifact;
use crate::media::{self, Media};
use axum::http::StatusCode;
use org_core::{artifacts, sha256_hex, ApiError, Principal};
use org_merge::{each_text, files_in, Version, ADDRESS};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::BTreeSet;

/// The file that somebody wants to show, if they may. One of a room is not shown outside of it.
/// `room` is where the artifact is seen.
pub(super) fn chosen(
    conn: &Connection,
    writer: &Principal,
    media_id: &str,
    room: Option<&str>,
) -> Result<Media, ApiError> {
    let file = media::readable(conn, writer, media_id)?.ok_or_else(media::not_found)?;
    if file.room_id.is_some() && file.room_id.as_deref() != room {
        return Err(artifacts::dm_scope_required());
    }
    Ok(file)
}

/// Refuses a payload that names a file by its address which its writer may not read, in whatever
/// field that is. In the middle of a text an address may also be an example, so there it only
/// counts with an ID as files have it.
pub(super) fn check_payload(
    conn: &Connection,
    writer: &Principal,
    payload: &Value,
    room: Option<&str>,
) -> Result<(), ApiError> {
    let mut named = BTreeSet::new();
    each_text(payload, &mut |text| {
        let is_address = text.starts_with(ADDRESS);
        let files = files_in(text).enumerate();
        let files = files.filter(|(at, id)| (is_address && *at == 0) || media::is_id(id));
        named.extend(files.map(|(_, id)| id.to_string()));
    });
    for id in named {
        chosen(conn, writer, &id, room).map_err(|err| match err.status {
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => ApiError::bad_request(
                "media_not_readable",
                "the payload names a file that you may not read",
            ),
            _ => err,
        })?;
    }
    Ok(())
}

/// The IDs of the files that a version has or names, wherever in it they are.
pub(super) fn named(version: &Version) -> BTreeSet<String> {
    let Version {
        content,
        file,
        payload,
        ..
    } = version;
    let mut named: BTreeSet<_> = file.iter().cloned().collect();
    let mut look = |text: &str| {
        let files = media::named_in(text).into_iter();
        named.extend(files.map(str::to_string));
    };
    look(content);
    each_text(payload, &mut look);
    named
}

/// Opens those of these files that the writer may read themselves to the readers of the artifact.
/// What is a room's stays the room's, and it is only noted that the artifact shows it.
pub(super) fn show(
    conn: &Connection,
    artifact: &Artifact,
    writer: &Principal,
    files: BTreeSet<String>,
) -> Result<(), ApiError> {
    let room = artifact.room(conn)?;
    for id in files {
        let file = match media::readable(conn, writer, &id) {
            Err(err) if err.status == StatusCode::FORBIDDEN => None,
            found => found?,
        };
        let Some(file) = file else { continue };
        let sql = match file.room_id.as_deref() {
            None => "INSERT OR IGNORE INTO artifact_media (media_id, artifact_id) VALUES (?1, ?2)",
            its if its == room => {
                "INSERT OR IGNORE INTO artifact_room_media (media_id, artifact_id) VALUES (?1, ?2)"
            }
            Some(_) => continue,
        };
        conn.prepare_cached(sql)?
            .execute([&file.id, &artifact.id])?;
    }
    Ok(())
}

/// An artifact is known by its text or, where it has none, by the file that stands for it.
pub(super) fn digest(content: &str, file: Option<&Media>) -> String {
    match file {
        Some(file) if content.is_empty() => file.sha256.clone(),
        _ => sha256_hex(content.as_bytes()),
    }
}
