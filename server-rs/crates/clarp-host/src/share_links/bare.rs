//! Photos and films as they go out: the picture, and not where or with what it was taken.
//!
//! Nobody is asked, and no app has to think of it: whatever makes the link, it is the Host that
//! sends. Somebody who wants to give the place away shares the file itself, as the file it is.

use std::io::{self, Read as _};
use std::sync::Arc;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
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
            Some(page) => parts_of(&page)?,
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

/// What a file is written after in a text.
const WRITTEN: &str = ";base64,";

/// The text with every photo that is written into it itself looked through like a file. `None`:
/// it stays as it is.
pub(super) fn in_text(text: &str) -> Result<Option<String>, ApiError> {
    let Some(parts) = parts_of(text)? else {
        return Ok(None);
    };
    let mut out = String::new();
    let read = Bare::new(text.as_bytes(), parts).read_to_string(&mut out);
    read.map_err(|why| refused(&why.into(), A_PICTURE))?;
    Ok(Some(out))
}

const A_PICTURE: &str = "a picture in it";

fn parts_of(text: &str) -> Result<Option<Vec<Part>>, ApiError> {
    let (mut parts, mut kept) = (Vec::new(), 0);
    let keep = |from: usize, to: usize| Part::Kept {
        from: from as u64,
        len: (to - from) as u64,
    };
    let low = text.to_ascii_lowercase();
    for (at, _) in low.match_indices(WRITTEN) {
        let from = at + WRITTEN.len();
        if from < kept {
            continue;
        }
        let begins = low[..at].rfind("data:").map(|begins| begins + 5);
        let kind = begins.map(|begins| &low[begins..at]).unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default();
        if let Some((len, bare)) = without_notes(&text[from..], kind)? {
            parts.push(keep(kept, from));
            parts.push(Part::Written(bare.into_bytes()));
            kept = from + len;
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    parts.push(keep(kept, text.len()));
    Ok(Some(parts))
}

/// The file that is written at the start of this, without its notes, and how much of the text it
/// was. `None`: it stays as it is.
fn without_notes(text: &str, kind: &str) -> Result<Option<(usize, String)>, ApiError> {
    let padded =
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    let base64 = GeneralPurpose::new(&STANDARD, padded);
    // Words on the next line may look like more of it: a picture that is whole without them is
    // taken without them. What is cut off in a drawing cannot be told.
    let mut ways = Vec::from(written(text));
    if is_text(kind) {
        ways.reverse();
    }
    let mut why = None;
    for (len, written) in ways {
        // One that cannot be read shows nothing either.
        let Ok(bytes) = base64.decode(&written) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        match bare_bytes(&bytes, kind) {
            Ok(bare) => return Ok(bare.map(|bare| (len, base64.encode(bare)))),
            Err(no) => why = Some(no),
        }
    }
    why.map_or(Ok(None), Err)
}

fn bare_bytes(bytes: &[u8], kind: &str) -> Result<Option<Vec<u8>>, ApiError> {
    if let Some(text) = str::from_utf8(bytes).ok().filter(|_| is_text(kind)) {
        return Ok(in_text(text)?.map(String::into_bytes));
    }
    let found = bare::look(bytes, bytes.len() as u64, kind);
    let found = found.map_err(|why| refused(&why, A_PICTURE))?;
    let Some(parts) = found.parts else {
        return Ok(None);
    };
    let mut bare = Vec::new();
    let read = Bare::new(bytes, parts).read_to_end(&mut bare);
    read.map_err(|why| refused(&why.into(), A_PICTURE))?;
    Ok(Some(bare))
}

/// Texts, pages and drawings, which photos can be written into.
fn is_text(kind: &str) -> bool {
    kind.starts_with("text/") || kind.starts_with("image/svg") || kind == "application/json"
}

/// How much of the text is one written file, and the file: its first line alone, and with the
/// lines after it that belong to it. They are all of one length but the last.
fn written(text: &str) -> [(usize, String); 2] {
    let line = |from: usize| {
        let of_it = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=');
        let len = text[from..].find(|ch| !of_it(ch));
        len.map_or(text.len(), |len| from + len)
    };
    let first = line(0);
    let (mut to, mut all, mut wide) = (first, text[..first].to_owned(), usize::MAX);
    while !all.ends_with('=') {
        let Some(from) = next_line(&text[to..]).map(|skipped| to + skipped) else {
            break;
        };
        let end = line(from);
        let len = end - from;
        if len == 0 || len > wide {
            break;
        }
        all.push_str(&text[from..end]);
        to = end;
        if wide != usize::MAX && len < wide {
            break;
        }
        wide = len;
    }
    [(first, text[..first].to_owned()), (to, all)]
}

/// How far it is to the next line, as a page, a style or a drawing breaks one.
fn next_line(text: &str) -> Option<usize> {
    const BLANK: [&str; 7] = [" ", "\t", "\r", "\\", "&#13;", "&#xd;", "&#xD;"];
    const BREAKS: [&str; 4] = ["\n", "&#10;", "&#xa;", "&#xA;"];
    let (mut rest, mut broken) = (text, false);
    loop {
        let after = |all: &[&str]| all.iter().find_map(|one| rest.strip_prefix(one));
        if let Some(left) = after(&BLANK) {
            rest = left;
        } else if let Some(left) = after(&BREAKS).filter(|_| !broken) {
            (rest, broken) = (left, true);
        } else {
            return broken.then(|| text.len() - rest.len());
        }
    }
}
