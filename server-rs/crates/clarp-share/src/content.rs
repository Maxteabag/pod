//! What a sealed artifact says of itself: all of it but the bytes of its files.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The form this Host writes, and the newest it reads.
pub const VERSION: u32 = 1;
/// The longest a sealed artifact is: the server keeps no more than this of everybody's together.
pub const SEALED_MOST: u64 = 100_000_000_000;
/// The longest manifest that is read into memory. Files are not part of it. No Host takes an
/// artifact whose text is half as long.
pub const MANIFEST_MOST: u64 = 32 * 1024 * 1024;
/// So many values stand in a manifest at most. A short one takes many times its length in memory.
const VALUES_MOST: usize = 500_000;
/// So many files an artifact has at most.
const FILES_MOST: usize = 2_000;

/// Whether this JSON has few enough values to be read into memory. It is asked before it is read.
pub(crate) fn few_enough(json: &[u8]) -> bool {
    let (mut values, mut in_text, mut escaped) = (0, false, false);
    for byte in json {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_text => escaped = true,
            b'"' => in_text = !in_text,
            b',' | b':' | b'[' | b'{' if !in_text => values += 1,
            _ => {}
        }
    }
    values <= VALUES_MOST
}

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
    /// How long the files are together, where they are not too many, and each is named once and
    /// told whole.
    pub(crate) fn files_len(&self) -> Option<u64> {
        if self.files.len() > FILES_MOST {
            return None;
        }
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
