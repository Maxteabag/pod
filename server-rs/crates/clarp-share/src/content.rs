//! What a sealed artifact says of itself: all of it but the bytes of its files.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The form this Host writes, and the newest it reads.
pub const VERSION: u32 = 1;
/// The longest manifest that is read into memory. Files are not part of it. What an artifact says
/// in text is far below this on every Host; it keeps a crafted one from filling the memory.
pub const MANIFEST_MOST: u64 = 256 * 1024 * 1024;

/// A file of the artifact. The bytes follow the manifest, in the order the files stand in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// How the payload names it. It means nothing outside this artifact.
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub bytes: u64,
    pub sha256: String,
}

/// An artifact as it was when it was shared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub version_label: String,
    /// What its kind shows, with the page or the text in it.
    pub payload: Map<String, Value>,
    /// Who sent it, as they wrote it themselves. Nothing vouches for it.
    #[serde(default)]
    pub from_name: String,
    /// Milliseconds since 1970.
    pub sent_at: i64,
    #[serde(default)]
    pub files: Vec<File>,
}

impl Manifest {
    /// How long the files are together, where each is named once and told whole.
    pub(crate) fn files_len(&self) -> Option<u64> {
        let mut ids = BTreeSet::new();
        self.files.iter().try_fold(0u64, |sum, file| {
            let told = file.sha256.len() == 64
                && file
                    .sha256
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
            (told && !file.id.is_empty() && ids.insert(file.id.as_str()))
                .then(|| sum.checked_add(file.bytes))?
        })
    }
}
