//! What the files are that a message names, so that an app shows it without asking for each first.
use crate::messages::RoomMessage;
use org_core::{artifacts, ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// So many names are looked up for one answer. An app asks for the rest by itself, as for what it
/// may not read.
const MOST: usize = 1000;
/// The longest title that is told, together with the content type and in bytes. What is longer is
/// not the name of a file.
const SAID_BYTES: usize = 1024;

/// As much of an artifact as is shown of it in a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct File {
    pub artifact_id: String,
    pub title: String,
    pub content_type: String,
    /// The bytes of it. A text has none.
    pub media_id: Option<String>,
    pub artifact_kind: Option<String>,
    pub revision: i64,
}

/// Looks up for one answer what its messages name.
pub(crate) struct Files<'a> {
    conn: &'a Connection,
    who: &'a Principal,
    left: usize,
}

impl<'a> Files<'a> {
    /// Only a person is told any. A Host goes by the signature of a message, which is over all that
    /// it gets.
    pub fn of(conn: &'a Connection, who: &'a Principal) -> Self {
        let left = if who.is_person() { MOST } else { 0 };
        Self { conn, who, left }
    }

    /// Those that the reader may read, each once and as it is now.
    pub fn named(&mut self, artifacts: &[String]) -> Result<Vec<File>, ApiError> {
        let mut files: Vec<File> = Vec::new();
        for id in artifacts.iter().take(self.left) {
            self.left -= 1;
            if !files.iter().any(|file| file.artifact_id == *id) {
                files.extend(self.read(id)?);
            }
        }
        Ok(files)
    }

    fn read(&self, id: &str) -> Result<Option<File>, ApiError> {
        if !artifacts::is_readable(self.conn, self.who, id)? {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT title, content_type, media_id, artifact_kind, revision FROM artifacts
             WHERE id = ?1 AND octet_length(title) + octet_length(content_type) <= ?2",
        )?;
        let file = stmt.query_row(params![id, SAID_BYTES], |row| {
            Ok(File {
                artifact_id: id.to_string(),
                title: row.get(0)?,
                content_type: row.get(1)?,
                media_id: row.get(2)?,
                artifact_kind: row.get(3)?,
                revision: row.get(4)?,
            })
        });
        Ok(file.optional()?)
    }
}

/// Says it in each of these messages.
pub(crate) fn tell(
    conn: &Connection,
    who: &Principal,
    messages: &mut [RoomMessage],
) -> Result<(), ApiError> {
    let mut files = Files::of(conn, who);
    // The latest first, for that is what they see first.
    for message in messages.iter_mut().rev() {
        message.files = files.named(&message.artifacts)?;
    }
    Ok(())
}
