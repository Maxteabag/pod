//! What a sealed artifact says of itself: all of it but the bytes of its files.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The form this Host writes, and the newest it reads.
pub const VERSION: u32 = 1;
/// A manifest longer than this takes more memory than a Host has for it without asking.
const LONG: u64 = 32 * 1024 * 1024;
/// So does one of more values than this: a short one takes many times its length in memory.
const MANY: u64 = 500_000;

/// How much a manifest is, told before any of it is held in memory.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Weight {
    /// How long it is as it was sealed.
    pub bytes: u64,
    /// How many values stand in it.
    pub values: u64,
}

impl Weight {
    /// Whether whoever it is for is asked before it is read. Nobody is asked before they send one:
    /// their own Host holds it already.
    pub fn is_large(&self) -> bool {
        self.bytes > LONG || self.values > MANY
    }
}

/// Counts the values of a JSON text that comes in pieces.
#[derive(Default)]
pub(crate) struct Scale {
    pub weight: Weight,
    in_text: bool,
    escaped: bool,
}

impl Scale {
    pub(crate) fn take(&mut self, json: &[u8]) {
        self.weight.bytes += json.len() as u64;
        for byte in json {
            match byte {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.in_text => self.escaped = true,
                b'"' => self.in_text = !self.in_text,
                b',' | b':' | b'[' | b'{' if !self.in_text => self.weight.values += 1,
                _ => {}
            }
        }
    }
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
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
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
