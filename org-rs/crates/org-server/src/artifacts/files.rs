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
    named_by(
        version.file.as_deref(),
        Some(&version.content),
        Some(&version.payload),
    )
}

/// The IDs of this file and of those that the text and the payload name, where there is one.
pub(super) fn named_by(
    file: Option<&str>,
    content: Option<&str>,
    payload: Option<&Value>,
) -> BTreeSet<String> {
    let mut named: BTreeSet<_> = file.map(str::to_string).into_iter().collect();
    let mut look = |text: &str| {
        let files = media::named_in(text).into_iter();
        named.extend(files.map(str::to_string));
    };
    look(content.unwrap_or_default());
    each_text(payload.unwrap_or(&Value::Null), &mut look);
    named
}

/// The file, if there is one that the writer may read.
fn open_to(
    conn: &Connection,
    writer: &Principal,
    media_id: &str,
) -> Result<Option<Media>, ApiError> {
    match media::readable(conn, writer, media_id) {
        Err(err) if err.status == StatusCode::FORBIDDEN => Ok(None),
        found => found,
    }
}

/// Gives a version that leaves this room files of its own, in place of those of the room that the
/// writer may read.
pub(super) fn take_along(
    conn: &Connection,
    writer: &Principal,
    version: &mut Version,
    room: &str,
) -> Result<(), ApiError> {
    for id in named(version) {
        let file = open_to(conn, writer, &id)?;
        let Some(file) = file.filter(|file| file.room_id.as_deref() == Some(room)) else {
            continue;
        };
        let own = media::send_on(conn, writer, &file)?;
        version.content = version.content.replace(&id, &own);
        // An ID has no letter that would stand in another way in JSON.
        let payload = version.payload.to_string().replace(&id, &own);
        version.payload = serde_json::from_str(&payload)?;
        if version.file.as_ref() == Some(&id) {
            version.file = Some(own);
        }
    }
    Ok(())
}

/// The files that a version of this artifact names and that only others show: whoever wrote them
/// there may not open them. Nobody else opens them either by saying the same again.
pub(super) fn named_in_vain(
    conn: &Connection,
    artifact_id: &str,
    version: &Version,
) -> Result<BTreeSet<String>, ApiError> {
    let mut elsewhere = conn.prepare_cached(
        "SELECT 1 FROM media_blobs WHERE id = ?1 AND shown = 1 AND NOT EXISTS (
             SELECT 1 FROM artifact_media WHERE media_id = ?1 AND artifact_id = ?2)",
    )?;
    let mut in_vain = BTreeSet::new();
    for id in named(version) {
        if elsewhere.exists([&*id, artifact_id])? {
            in_vain.insert(id);
        }
    }
    Ok(in_vain)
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
        let Some(file) = open_to(conn, writer, &id)? else {
            continue;
        };
        let sql = match file.room_id.as_deref() {
            None => "INSERT OR IGNORE INTO artifact_media (media_id, artifact_id) VALUES (?1, ?2)",
            its if its == room => {
                "INSERT OR IGNORE INTO artifact_room_media (media_id, artifact_id) VALUES (?1, ?2)"
            }
            Some(_) => continue,
        };
        conn.prepare_cached(sql)?
            .execute([&file.id, &artifact.id])?;
        // It may be from another one of those who write here.
        conn.prepare_cached(
            "UPDATE media_uploads SET shown = 1
             WHERE media_id = ?1 AND user_id IN (SELECT ?2
                 UNION SELECT owner_user_id FROM artifacts WHERE id = ?3
                 UNION SELECT updated_by FROM artifact_revisions WHERE artifact_id = ?3)",
        )?
        .execute([&file.id, &writer.user_id, &artifact.id])?;
    }
    Ok(())
}

/// Somebody names these files who asks again for what was done before, or was not the first. They
/// have sent them once more for that, and those that the artifact shows go with it all the same.
pub(super) fn shown_before(
    conn: &Connection,
    artifact_id: &str,
    who: &Principal,
    files: BTreeSet<String>,
) -> Result<(), ApiError> {
    let mut stmt = conn.prepare_cached(
        "UPDATE media_uploads SET shown = 1
         WHERE media_id = ?1 AND user_id = ?2 AND media_id IN (
             SELECT media_id FROM artifact_media WHERE artifact_id = ?3)",
    )?;
    for id in files {
        stmt.execute([&*id, &who.user_id, artifact_id])?;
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
