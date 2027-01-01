//! The sealed form.
//!
//! ```text
//! header   "podshare", the version of the form (4 bytes), 4 zero bytes, a random salt (16 bytes)
//! segments 1 MiB each, the last one shorter, each followed by its 16 byte tag (AES-256-GCM)
//! ```
//!
//! In the segments lie the length of the manifest (8 bytes), the manifest as JSON, and the files
//! one after another. The nonce of a segment is its number and whether it is the last, and the
//! header is authenticated with every one: nothing can be cut off, moved or taken from another.
//!
//! The salt is new for each sealing. Where a Host begins again after a restart and a file is
//! another by then, no key has sealed two different things.

use std::io::{self, Read, Write};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::error::Unspecified;
use sha2::{Digest as _, Sha256};

use crate::content::{File, MANIFEST_MOST, Manifest, SEALED_MOST, VERSION, few_enough};
use crate::link::{Secrets, salt};

const MAGIC: &[u8; 8] = b"podshare";
const HEADER: usize = 32;
const SEGMENT: usize = 1024 * 1024;
const TAG: usize = 16;
const SEALED_SEGMENT: u64 = (SEGMENT + TAG) as u64;

/// Why an artifact was not sealed.
#[derive(Debug)]
pub enum Unsealed {
    /// A file is not what the manifest says of it: it changed since. Its place in the manifest.
    Changed(usize),
    /// The manifest cannot be sent: too long, or a file named twice.
    Manifest,
    Io(io::Error),
    Crypto,
}

/// Why sealed bytes were not opened.
#[derive(Debug)]
pub enum Unopened {
    /// They are not what was sealed with this link.
    Damaged,
    /// A newer Pod sealed them in a form this one does not read.
    Newer,
    Io(io::Error),
}

impl From<io::Error> for Unsealed {
    fn from(why: io::Error) -> Self {
        Self::Io(why)
    }
}

impl From<Unspecified> for Unsealed {
    fn from(_: Unspecified) -> Self {
        Self::Crypto
    }
}

impl From<Unspecified> for Unopened {
    fn from(_: Unspecified) -> Self {
        Self::Damaged
    }
}

fn key(secrets: &Secrets, header: &[u8; HEADER]) -> Result<LessSafeKey, Unspecified> {
    let bytes = secrets.content(&header[16..])?;
    Ok(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &bytes)?))
}

fn nonce(number: u64, last: bool) -> Nonce {
    let mut bytes = [0; 12];
    bytes[3..11].copy_from_slice(&number.to_be_bytes());
    bytes[11] = u8::from(last);
    Nonce::assume_unique_for_key(bytes)
}

fn manifest_bytes(manifest: &Manifest) -> Option<(Vec<u8>, u64)> {
    let said = serde_json::to_vec(manifest).ok()?;
    let len = said.len() as u64;
    if len > MANIFEST_MOST || !few_enough(&said) {
        return None;
    }
    let plain = manifest.files_len()?.checked_add(len)?.checked_add(8)?;
    Some((said, plain))
}

fn sealed(plain: u64) -> Option<u64> {
    let segments = plain.div_ceil(SEGMENT as u64);
    segments
        .checked_mul(TAG as u64)?
        .checked_add(plain)?
        .checked_add(HEADER as u64)
}

/// How long this artifact is sealed, known before a byte of it is read. `None`: it is too long,
/// has too many files, or names one twice.
pub fn sealed_len(manifest: &Manifest) -> Option<u64> {
    sealed(manifest_bytes(manifest)?.1).filter(|len| *len <= SEALED_MOST)
}

struct Sealer<W> {
    out: W,
    key: LessSafeKey,
    header: [u8; HEADER],
    number: u64,
    segment: Vec<u8>,
}

impl<W: Write> Sealer<W> {
    fn segment(&mut self, last: bool) -> Result<(), Unsealed> {
        let nonce = nonce(self.number, last);
        let header = Aad::from(self.header);
        self.key
            .seal_in_place_append_tag(nonce, header, &mut self.segment)?;
        self.out.write_all(&self.segment)?;
        self.segment.clear();
        self.number += 1;
        Ok(())
    }

    fn take(&mut self, mut bytes: &[u8]) -> Result<(), Unsealed> {
        while !bytes.is_empty() {
            // A full one goes out only when more follows: the last is marked as such.
            if self.segment.len() == SEGMENT {
                self.segment(false)?;
            }
            let fits = bytes.len().min(SEGMENT - self.segment.len());
            self.segment.extend_from_slice(&bytes[..fits]);
            bytes = &bytes[fits..];
        }
        Ok(())
    }
}

/// Seals an artifact. `file` opens each file of the manifest by its place in it.
///
/// What was written is of no use when this fails.
///
/// # Errors
/// A file is another than the manifest says, or cannot be read, or nothing can be written.
pub fn seal<R: Read>(
    secrets: &Secrets,
    manifest: &Manifest,
    file: impl FnMut(usize) -> io::Result<R>,
    out: impl Write,
) -> Result<(), Unsealed> {
    let (said, _) = manifest_bytes(manifest).ok_or(Unsealed::Manifest)?;
    seal_said(secrets, &said, &manifest.files, file, out)
}

/// Seals what is said and the files that it tells of.
pub(crate) fn seal_said<R: Read>(
    secrets: &Secrets,
    said: &[u8],
    files: &[File],
    mut file: impl FnMut(usize) -> io::Result<R>,
    mut out: impl Write,
) -> Result<(), Unsealed> {
    let mut header = [0; HEADER];
    header[..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&VERSION.to_be_bytes());
    header[16..].copy_from_slice(&salt()?);
    out.write_all(&header)?;
    let mut sealer = Sealer {
        out,
        key: key(secrets, &header)?,
        header,
        number: 0,
        segment: Vec::with_capacity(SEGMENT + TAG),
    };
    sealer.take(&(said.len() as u64).to_be_bytes())?;
    sealer.take(said)?;
    let mut piece = vec![0; 256 * 1024];
    for (at, told) in files.iter().enumerate() {
        let mut from = file(at)?;
        let (mut digest, mut len) = (Sha256::new(), 0u64);
        loop {
            let read = match from.read(&mut piece) {
                Ok(0) => break,
                Ok(read) => read,
                Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
                Err(why) => return Err(why.into()),
            };
            len += read as u64;
            if len > told.bytes {
                return Err(Unsealed::Changed(at));
            }
            digest.update(&piece[..read]);
            sealer.take(&piece[..read])?;
        }
        if len != told.bytes || format!("{:x}", digest.finalize()) != told.sha256 {
            return Err(Unsealed::Changed(at));
        }
    }
    sealer.segment(true)?;
    sealer.out.flush()?;
    Ok(())
}

/// The plain bytes, each given out only after its segment proved to be what was sealed.
struct Opener<R> {
    from: R,
    key: LessSafeKey,
    header: [u8; HEADER],
    number: u64,
    left: u64,
    segment: Vec<u8>,
    at: usize,
}

impl<R: Read> Opener<R> {
    fn next(&mut self) -> Result<(), Unopened> {
        let len = self.left.min(SEALED_SEGMENT);
        self.left -= len;
        self.segment.clear();
        self.at = 0;
        (&mut self.from).take(len).read_to_end(&mut self.segment)?;
        if self.segment.len() as u64 != len {
            return Err(Unopened::Damaged);
        }
        let nonce = nonce(self.number, self.left == 0);
        let header = Aad::from(self.header);
        let plain = self
            .key
            .open_in_place(nonce, header, &mut self.segment)?
            .len();
        self.segment.truncate(plain);
        self.number += 1;
        Ok(())
    }

    /// Gives `len` bytes on, piece by piece.
    fn give(
        &mut self,
        mut len: u64,
        mut to: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), Unopened> {
        while len > 0 {
            if self.at == self.segment.len() {
                if self.left == 0 {
                    return Err(Unopened::Damaged);
                }
                self.next()?;
                continue;
            }
            let here = &self.segment[self.at..];
            let fits = usize::try_from(len).map_or(here.len(), |len| len.min(here.len()));
            to(&here[..fits])?;
            self.at += fits;
            len -= fits as u64;
        }
        Ok(())
    }
}

impl From<io::Error> for Unopened {
    fn from(why: io::Error) -> Self {
        Self::Io(why)
    }
}

/// A sealed artifact whose manifest was read. Its files follow.
pub struct Opened<R> {
    opener: Opener<R>,
    manifest: Manifest,
    /// How many of its files were read.
    read: usize,
}

impl<R: Read> Opened<R> {
    /// Opens sealed bytes, `len` of them in all.
    ///
    /// # Errors
    /// They were not sealed with this link, are not whole, or are of a newer form.
    pub fn new(secrets: &Secrets, mut from: R, len: u64) -> Result<Self, Unopened> {
        let left = len
            .checked_sub(HEADER as u64)
            .filter(|left| *left > 0)
            .ok_or(Unopened::Damaged)?;
        let mut header = [0; HEADER];
        from.read_exact(&mut header)
            .map_err(|why| match why.kind() {
                io::ErrorKind::UnexpectedEof => Unopened::Damaged,
                _ => Unopened::Io(why),
            })?;
        let (magic, rest) = header.split_at(8);
        if magic != MAGIC {
            return Err(Unopened::Damaged);
        }
        if rest[..4] != VERSION.to_be_bytes() {
            return Err(Unopened::Newer);
        }
        let mut opener = Opener {
            from,
            key: key(secrets, &header)?,
            header,
            number: 0,
            left,
            segment: Vec::new(),
            at: 0,
        };
        let mut long = Vec::with_capacity(8);
        opener.give(8, |bytes| long.write_all(bytes))?;
        let long = long.try_into().map_or(u64::MAX, u64::from_be_bytes);
        if long > MANIFEST_MOST || long > len {
            return Err(Unopened::Damaged);
        }
        let mut said = Vec::new();
        opener.give(long, |bytes| said.write_all(bytes))?;
        if !few_enough(&said) {
            return Err(Unopened::Damaged);
        }
        let manifest: Manifest = serde_json::from_slice(&said).map_err(|_| Unopened::Damaged)?;
        // What is told of the files is all that follows, and nothing else does.
        let whole = manifest
            .files_len()
            .and_then(|files| files.checked_add(long)?.checked_add(8))
            .and_then(sealed);
        if whole != Some(len) {
            return Err(Unopened::Damaged);
        }
        Ok(Self {
            opener,
            manifest,
            read: 0,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Writes the next file of the manifest to `to`, and says which it was; `None` after the last.
    /// What was written is to be kept only when this succeeds.
    ///
    /// # Errors
    /// The bytes are not what was sealed, or nothing can be written.
    pub fn next_file(&mut self, to: &mut impl Write) -> Result<Option<&File>, Unopened> {
        let Some(told) = self.manifest.files.get(self.read) else {
            return Ok(None);
        };
        let mut digest = Sha256::new();
        self.opener.give(told.bytes, |bytes| {
            digest.update(bytes);
            to.write_all(bytes)
        })?;
        if format!("{:x}", digest.finalize()) != told.sha256 {
            return Err(Unopened::Damaged);
        }
        self.read += 1;
        Ok(Some(told))
    }
}
