//! A picture or a film without what it says beside what it shows.
//!
//! A telephone writes into every photo and film where it was taken, with which device and how.
//! None of it can be seen in the picture, so whoever sends one does not know that it goes along.
//! [`look`] finds what has to go and says how the rest is put together ([`Part`]). Nothing is
//! drawn anew: the picture itself stays what it was, byte for byte, and so does how it is turned.
//!
//! What is kept is named, and everything else goes, so that a note nobody here knows yet goes too.
//! Of a kind that cannot be read here nothing is promised: it is [`Unread`], and not sent.
//! What the viewer is shown stays, also where it names a place: subtitles, and the picture.

use std::collections::VecDeque;
use std::io;

use serde::{Deserialize, Serialize};

pub use addresses::{InText, in_text};

mod addresses;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod addresses_tests;
mod exif;
mod film;
mod matroska;
mod picture;
mod subtitles;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

/// Something that can be read at any place.
pub trait Bytes {
    /// The bytes from `from` on, `most` at most, fewer only at the end.
    ///
    /// # Errors
    /// They cannot be read.
    fn read_at(&self, from: u64, most: usize) -> io::Result<Vec<u8>>;
}

impl Bytes for [u8] {
    fn read_at(&self, from: u64, most: usize) -> io::Result<Vec<u8>> {
        let from = usize::try_from(from).unwrap_or(usize::MAX).min(self.len());
        let to = from.saturating_add(most).min(self.len());
        Ok(self[from..to].to_vec())
    }
}

impl<B: Bytes + ?Sized> Bytes for &B {
    fn read_at(&self, from: u64, most: usize) -> io::Result<Vec<u8>> {
        (**self).read_at(from, most)
    }
}

/// A piece of what goes out, in its order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// As it stands in the original.
    Kept {
        from: u64,
        len: u64,
    },
    /// So many zeros, where nothing may move.
    Blank(u64),
    Written(Vec<u8>),
}

impl Part {
    pub fn len(&self) -> u64 {
        match self {
            Self::Kept { len, .. } | Self::Blank(len) => *len,
            Self::Written(bytes) => bytes.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What was found in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// How it goes out. `None`: as it is.
    pub parts: Option<Vec<Part>>,
    /// It says where it was taken.
    pub place: bool,
}

impl Found {
    const AS_IT_IS: Self = Self {
        parts: None,
        place: false,
    };
}

/// Why nothing can be said of a file.
#[derive(Debug)]
pub enum Unread {
    /// It is a picture or a film of a kind that is not read here, or it is broken.
    Unknown,
    Io(io::Error),
}

impl From<io::Error> for Unread {
    fn from(why: io::Error) -> Self {
        Self::Io(why)
    }
}

/// Pictures that are drawn and not taken.
const DRAWN: [&str; 6] = [
    "image/svg+xml",
    "image/bmp",
    "image/x-ms-bmp",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/x-portable-pixmap",
];

/// Whether a file with this at its start is a picture or a film that is looked through here, or
/// one that would have to be.
fn begins_like_one(head: &[u8]) -> bool {
    head.starts_with(&[0xff, 0xd8, 0xff])
        || head.starts_with(picture::PNG)
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
        || head.starts_with(b"GIF8")
        || head.starts_with(matroska::BEGINS)
        || film::is_one(head)
        || exif::is_tiff(head)
}

/// What a file says beside what it shows, by what it is and not by what it is called.
///
/// # Errors
/// It is a picture or a film that is not understood here, or it cannot be read.
pub fn look(of: &(impl Bytes + ?Sized), len: u64, content_type: &str) -> Result<Found, Unread> {
    let content_type = content_type.to_ascii_lowercase();
    let head = of.read_at(0, 16)?;
    let whole = || of.read_at(0, usize::try_from(len).unwrap_or(usize::MAX));
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return picture::jpeg(&whole()?);
    }
    if head.starts_with(picture::PNG) {
        return picture::png(&whole()?);
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return picture::webp(&whole()?);
    }
    if head.starts_with(b"GIF8") {
        return picture::gif(&whole()?);
    }
    if film::is_one(&head) {
        return film::look(of, len, content_type.starts_with("audio/"));
    }
    if head.starts_with(matroska::BEGINS) {
        return matroska::look(of, len);
    }
    let taken = content_type.starts_with("image/") || content_type.starts_with("video/");
    if exif::is_tiff(&head) || (taken && !DRAWN.contains(&content_type.as_str())) {
        return Err(Unread::Unknown);
    }
    Ok(Found::AS_IT_IS)
}

/// Whether a file that goes out as it is says where it was taken, as far as can be told here.
///
/// # Errors
/// It cannot be read.
pub fn names_a_place(of: &(impl Bytes + ?Sized), len: u64, content_type: &str) -> io::Result<bool> {
    match look(of, len, content_type) {
        Ok(found) => Ok(found.place),
        Err(Unread::Io(why)) => Err(why),
        Err(Unread::Unknown) => {
            let head = of.read_at(0, 16)?;
            if !exif::is_tiff(&head) {
                return Ok(false);
            }
            let whole = of.read_at(0, usize::try_from(len).unwrap_or(usize::MAX))?;
            Ok(exif::read(&whole).place)
        }
    }
}

/// What goes out, put together as it is read. It ends early where the original does.
pub struct Bare<B> {
    of: B,
    parts: VecDeque<Part>,
    /// How much of the first part is read.
    at: u64,
}

impl<B: Bytes> Bare<B> {
    pub fn new(of: B, parts: Vec<Part>) -> Self {
        Self {
            of,
            parts: parts.into(),
            at: 0,
        }
    }
}

impl<B: Bytes> io::Read for Bare<B> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        while self.parts.front().is_some_and(|part| self.at >= part.len()) {
            self.parts.pop_front();
            self.at = 0;
        }
        let Some(part) = self.parts.front() else {
            return Ok(0);
        };
        let left = usize::try_from(part.len() - self.at).unwrap_or(usize::MAX);
        let most = left.min(to.len());
        let read = match part {
            Part::Blank(_) => {
                to[..most].fill(0);
                most
            }
            Part::Written(bytes) => {
                let from = usize::try_from(self.at).unwrap_or(usize::MAX);
                let bytes = bytes.iter().skip(from).take(most);
                to.iter_mut()
                    .zip(bytes)
                    .map(|(to, byte)| *to = *byte)
                    .count()
            }
            Part::Kept { from, .. } => {
                let bytes = self.of.read_at(from + self.at, most)?;
                to[..bytes.len()].copy_from_slice(&bytes);
                bytes.len()
            }
        };
        self.at += read as u64;
        Ok(read)
    }
}

/// Puts a file together from pieces of it, those next to each other as one.
#[derive(Default)]
struct Pieces(Vec<Part>);

impl Pieces {
    fn keep(&mut self, from: u64, len: u64) {
        match self.0.last_mut() {
            _ if len == 0 => {}
            Some(Part::Kept { from: at, len: had }) if *at + *had == from => *had += len,
            _ => self.0.push(Part::Kept { from, len }),
        }
    }

    fn write(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.0.push(Part::Written(bytes));
        }
    }

    /// `None` where it is the whole file, as it stands.
    fn of(self, len: u64) -> Option<Vec<Part>> {
        (self.0 != [Part::Kept { from: 0, len }]).then_some(self.0)
    }
}

/// Changes of a file in which nothing may move: others in it say at which byte they stand.
#[derive(Default)]
struct InPlace(Vec<(u64, Vec<u8>, u64)>);

impl InPlace {
    /// `begins` from there on, and zeros for the rest of `len`.
    fn blank(&mut self, from: u64, begins: Vec<u8>, len: u64) {
        if len > 0 {
            self.0.push((from, begins, len));
        }
    }

    /// Where two changes meet in one place, the file is not what it was read as.
    fn of(mut self, whole: u64) -> Result<Option<Vec<Part>>, Unread> {
        self.0.sort_by_key(|(from, ..)| *from);
        let (mut pieces, mut at) = (Pieces::default(), 0);
        for (from, begins, len) in self.0 {
            let end = from.checked_add(len).ok_or(Unread::Unknown)?;
            let rest = len.checked_sub(begins.len() as u64);
            let rest = rest.filter(|_| from >= at && end <= whole);
            let rest = rest.ok_or(Unread::Unknown)?;
            pieces.keep(at, from - at);
            pieces.write(begins);
            if rest > 0 {
                pieces.0.push(Part::Blank(rest));
            }
            at = end;
        }
        pieces.keep(at, whole - at);
        Ok(pieces.of(whole))
    }
}

/// A number written with its highest byte first, in up to eight bytes.
fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |sum, byte| (sum << 8) | u64::from(*byte))
}

fn be16(bytes: &[u8], at: usize) -> Option<usize> {
    bytes.get(at..at + 2).map(|two| number(two) as usize)
}

fn has(text: &[u8], words: &[u8]) -> bool {
    text.windows(words.len()).any(|window| window == words)
}
