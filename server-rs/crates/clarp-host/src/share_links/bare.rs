//! Photos and films as they go out: the picture, and not where or with what it was taken.
//!
//! Nobody is asked, and no app has to think of it: whatever makes the link, it is the Host that
//! sends. Somebody who wants to give the place away shares the file itself, as the file it is.

use std::io::{self, Read as _};
use std::sync::Arc;

use axum::http::StatusCode;
use clarp_ports::blobs::Blobs;
use clarp_share::File;
use clarp_share::bare::{self, Bare, Bytes, Part, Unread};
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
}

fn refused(why: &Unread, name: &str) -> ApiError {
    let (why, words) = match why {
        Unread::Unknown => (
            "notes_unread",
            format!(
                "Pod cannot take out of {name} where it was taken and with what. Share it as a \
                 file to send it as it is."
            ),
        ),
        Unread::Io(_) => (
            "file_gone",
            format!("The file {name} cannot be read on this computer."),
        ),
    };
    code(StatusCode::CONFLICT, why, words)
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
        let unread = |why: &Unread| refused(why, &file.name);
        if original == Some(file.id.as_str()) {
            let place = bare::names_a_place(&of, file.bytes, &file.content_type);
            bared.contains_place = place.map_err(|why| unread(&why.into()))?;
            bared.parts.push(None);
            continue;
        }
        let page = is_text(&file.content_type.to_ascii_lowercase());
        let page = page.then(|| page_of(&of, file.bytes)).transpose();
        let found = match page.map_err(|why| unread(&why.into()))?.flatten() {
            Some(page) => bare::in_text(&page).map_err(|why| unread(&why))?,
            None => {
                let found = bare::look(&of, file.bytes, &file.content_type);
                found.map_err(|why| unread(&why))?.parts
            }
        };
        if let Some(parts) = &found {
            bared.taken_out = true;
            file.bytes = parts.iter().map(Part::len).sum();
            file.sha256 = match sent {
                true => hash(Bare::new(of, parts.clone())).map_err(|why| unread(&why.into()))?,
                false => "0".repeat(64),
            };
        }
        bared.parts.push(found);
    }
    Ok(bared)
}

/// A text that is a file. `None`: it is only called one.
fn page_of(of: &Blob, len: u64) -> io::Result<Option<String>> {
    let whole = of.read_at(0, usize::try_from(len).unwrap_or(usize::MAX))?;
    Ok(String::from_utf8(whole).ok())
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

/// The text with every photo that is written into it itself looked through like a file. `None`:
/// it stays as it is.
pub(super) fn in_text(text: &str) -> Result<Option<String>, ApiError> {
    const A_PICTURE: &str = "a picture in it";
    let parts = bare::in_text(text).map_err(|why| refused(&why, A_PICTURE))?;
    let Some(parts) = parts else {
        return Ok(None);
    };
    let mut out = String::new();
    let read = Bare::new(text.as_bytes(), parts).read_to_string(&mut out);
    read.map_err(|why| refused(&why.into(), A_PICTURE))?;
    Ok(Some(out))
}

/// Texts, pages and drawings, which photos can be written into.
fn is_text(kind: &str) -> bool {
    kind.starts_with("text/") || kind.starts_with("image/svg") || kind == "application/json"
}
