//! Photos and films as they go out: the picture, and not where or with what it was taken.
//!
//! Nobody is asked, and no app has to think of it: whatever makes the link, it is the Host that
//! sends. Somebody who wants to give the place away shares the file itself, as the file it is.

use std::io::{self, Read as _};
use std::sync::Arc;

use axum::http::StatusCode;
use clarp_ports::blobs::Blobs;
use clarp_share::File;
use clarp_share::bare::{self, Bare, Bytes, InText, Part, Unread};
use sha2::{Digest as _, Sha256};

use super::code;
use crate::edge::ApiError;

/// A file of this Host, by the name it is kept under.
pub(super) struct Blob {
    pub blobs: Arc<dyn Blobs>,
    pub name: String,
}

impl Bytes for Blob {
    fn read_at(&self, from: u64, most: usize) -> io::Result<Vec<u8>> {
        let read = self.blobs.read(&self.name, from, most);
        read.map_err(|why| io::Error::other(why.to_string()))
    }
}

/// What became of the files of an artifact.
#[derive(Debug, Default)]
pub(super) struct Bared {
    /// How each goes out. `None`: as it is kept.
    pub parts: Vec<Option<Vec<Part>>>,
    /// Something of where or with what one was taken stays here.
    pub taken_out: bool,
    /// The file itself is shared, and it says where it was taken.
    pub contains_place: bool,
    /// What could not be looked through, each by what it is. It goes out as it is kept.
    pub unchecked: Vec<String>,
}

fn gone(name: &str) -> ApiError {
    let words = format!("The file {name} cannot be read on this computer.");
    code(StatusCode::CONFLICT, "file_gone", words)
}

/// Looks through the files of an artifact, and says in `files` how they go out. `original` is the
/// one that is shared as the file it is. Only what is `sent` is read from end to end: whoever
/// asks whether it can be sent does not wait for that.
pub(super) fn files(
    blobs: &Arc<dyn Blobs>,
    names: &[String],
    files: &mut [File],
    original: Option<&str>,
    sent: bool,
) -> Result<Bared, ApiError> {
    let mut bared = Bared::default();
    for (file, name) in files.iter_mut().zip(names) {
        let of = Blob {
            blobs: blobs.clone(),
            name: name.clone(),
        };
        if original == Some(file.id.as_str()) {
            let place = bare::names_a_place(&of, file.bytes, &file.content_type);
            bared.contains_place = place.map_err(|_| gone(&file.name))?;
            bared.parts.push(None);
            continue;
        }
        let found = match look(&of, file) {
            Ok(found) => found,
            Err(Unread::Io(_)) => return Err(gone(&file.name)),
            Err(Unread::Unknown) => InText {
                parts: None,
                unchecked: vec![file.sha256.clone()],
            },
        };
        bared.unchecked.extend(found.unchecked);
        if let Some(parts) = &found.parts {
            bared.taken_out = true;
            file.bytes = parts.iter().map(Part::len).sum();
            file.sha256 = match sent {
                true => hash(Bare::new(of, parts.clone())).map_err(|_| gone(&file.name))?,
                false => "0".repeat(64),
            };
        }
        bared.parts.push(found.parts);
    }
    Ok(bared)
}

/// A photo or a film, or the ones in a text.
fn look(of: &Blob, file: &File) -> Result<InText, Unread> {
    if is_text(&file.content_type.to_ascii_lowercase()) {
        let whole = of.read_at(0, usize::try_from(file.bytes).unwrap_or(usize::MAX))?;
        match String::from_utf8(whole) {
            Ok(text) => return Ok(bare::in_text(&text)),
            // It is written in another way, and a photo in it cannot be taken out there.
            Err(why) => {
                let found = bare::in_text(&wide(why.as_bytes()));
                if found != InText::default() {
                    return Err(Unread::Unknown);
                }
            }
        }
    }
    let found = bare::look(of, file.bytes, &file.content_type)?;
    Ok(InText {
        parts: found.parts,
        unchecked: Vec::new(),
    })
}

/// The letters of a text that has two bytes for each of them. All that a photo is written with
/// has an empty one among them.
fn wide(text: &[u8]) -> String {
    let letters = text.iter().filter(|byte| **byte != 0);
    letters.map(|byte| char::from(*byte)).collect()
}

fn hash(mut of: impl io::Read) -> io::Result<String> {
    let (mut digest, mut piece) = (Sha256::new(), vec![0; 256 * 1024]);
    loop {
        match of.read(&mut piece)? {
            0 => return Ok(format!("{:x}", digest.finalize())),
            read => digest.update(&piece[..read]),
        }
    }
}

/// The text with every photo that is written into it looked through like a file. `None`: it stays
/// as it is.
pub(super) fn in_text(text: &str, bared: &mut Bared) -> Result<Option<String>, ApiError> {
    let found = bare::in_text(text);
    bared.unchecked.extend(found.unchecked);
    let Some(parts) = found.parts else {
        return Ok(None);
    };
    bared.taken_out = true;
    let mut out = String::new();
    let read = Bare::new(text.as_bytes(), parts).read_to_string(&mut out);
    read.map_err(|_| gone("of this"))?;
    Ok(Some(out))
}

/// Texts, pages and drawings, which photos can be written into.
fn is_text(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default().trim_end();
    kind.starts_with("text/")
        || kind.starts_with("image/svg")
        || ["json", "xml", "javascript", "ecmascript"]
            .iter()
            .any(|ends| kind.starts_with("application/") && kind.ends_with(ends))
}
