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

use std::io::{self, BufReader, Read, Write};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::error::Unspecified;
use sha2::{Digest as _, Sha256};

use crate::content::{File, Manifest, Scale, VERSION, Weight};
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
    /// The manifest cannot be sent: a file is named twice, or not told whole.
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

/// Counts what is written, and keeps none of it.
struct Count(u64);

impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How long the manifest is as it is sealed, and how long all of it is together.
fn lengths(manifest: &Manifest) -> Option<(u64, u64)> {
    let mut said = Count(0);
    serde_json::to_writer(&mut said, manifest).ok()?;
    let plain = manifest.files_len()?.checked_add(said.0)?.checked_add(8)?;
    Some((said.0, plain))
}

fn sealed(plain: u64) -> Option<u64> {
    let segments = plain.div_ceil(SEGMENT as u64);
    segments
        .checked_mul(TAG as u64)?
        .checked_add(plain)?
        .checked_add(HEADER as u64)
}

/// How long this artifact is sealed, known before a byte of its files is read. `None`: it names a
/// file twice, or does not tell one whole.
pub fn sealed_len(manifest: &Manifest) -> Option<u64> {
    sealed(lengths(manifest)?.1)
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

/// A manifest is written into it as it is put into words, and never lies in memory as a whole.
impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.take(bytes) {
            Ok(()) => Ok(bytes.len()),
            Err(Unsealed::Io(why)) => Err(why),
            Err(why) => Err(io::Error::other(format!("{why:?}"))),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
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
    let (len, _) = lengths(manifest).ok_or(Unsealed::Manifest)?;
    let said = |sealer: &mut Sealer<_>| {
        serde_json::to_writer(sealer, manifest).map_err(|why| Unsealed::Io(why.into()))
    };
    seal_said(secrets, len, said, &manifest.files, file, out)
}

/// Seals what is said, `len` bytes of it, and the files that it tells of.
fn seal_said<R: Read, W: Write>(
    secrets: &Secrets,
    len: u64,
    said: impl FnOnce(&mut Sealer<W>) -> Result<(), Unsealed>,
    files: &[File],
    mut file: impl FnMut(usize) -> io::Result<R>,
    mut out: W,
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
    sealer.take(&len.to_be_bytes())?;
    said(&mut sealer)?;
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

/// Seals words that no Host writes.
#[cfg(test)]
pub(crate) fn seal_any(secrets: &Secrets, said: &[u8], out: impl Write) -> Result<(), Unsealed> {
    let none = |_| Ok(io::empty());
    seal_said(
        secrets,
        said.len() as u64,
        |sealer| sealer.take(said),
        &[],
        none,
        out,
    )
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

/// The manifest, as it is opened. What is no whole segment ends it.
struct Said<'a, R> {
    opener: &'a mut Opener<R>,
    left: u64,
    /// Why it ended before its end.
    why: Option<Unopened>,
}

impl<R: Read> Read for Said<'_, R> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let (fits, mut at) = (self.left.min(to.len() as u64), 0);
        let given = self.opener.give(fits, |bytes| {
            to[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
            Ok(())
        });
        if let Err(why) = given {
            self.why = Some(why);
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.left -= fits;
        Ok(at)
    }
}

impl From<io::Error> for Unopened {
    fn from(why: io::Error) -> Self {
        Self::Io(why)
    }
}

/// Sealed bytes of which only the header was read, and how long the manifest is that follows.
struct Begun<R> {
    opener: Opener<R>,
    said: u64,
}

impl<R: Read> Begun<R> {
    fn new(secrets: &Secrets, mut from: R, len: u64) -> Result<Self, Unopened> {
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
        let said = long.try_into().map_or(u64::MAX, u64::from_be_bytes);
        if said > len {
            return Err(Unopened::Damaged);
        }
        Ok(Self { opener, said })
    }
}

/// How much the manifest of these sealed bytes is, without holding it. To be asked before
/// [`Opened::new`], which holds all of it.
///
/// # Errors
/// As for [`Opened::new`].
pub fn weigh(secrets: &Secrets, from: impl Read, len: u64) -> Result<Weight, Unopened> {
    let Begun { mut opener, said } = Begun::new(secrets, from, len)?;
    let mut scale = Scale::default();
    opener.give(said, |bytes| {
        scale.take(bytes);
        Ok(())
    })?;
    Ok(scale.weight)
}

/// A sealed artifact whose manifest was read. Its files follow.
pub struct Opened<R> {
    opener: Opener<R>,
    manifest: Manifest,
    files: Vec<File>,
    /// How many of its files were read.
    read: usize,
}

impl<R: Read> Opened<R> {
    /// Opens sealed bytes, `len` of them in all. The manifest is held in memory, however much it is.
    ///
    /// # Errors
    /// They were not sealed with this link, are not whole, or are of a newer form.
    pub fn new(secrets: &Secrets, from: R, len: u64) -> Result<Self, Unopened> {
        let Begun {
            mut opener,
            said: long,
        } = Begun::new(secrets, from, len)?;
        let mut said = Said {
            opener: &mut opener,
            left: long,
            why: None,
        };
        let read = serde_json::from_reader(BufReader::new(&mut said));
        let manifest: Manifest = match (read, said.why) {
            (_, Some(why)) => return Err(why),
            (Err(_), None) => return Err(Unopened::Damaged),
            (Ok(read), None) => read,
        };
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
            files: manifest.files.clone(),
            manifest,
            read: 0,
        })
    }

    /// The files of an artifact that was opened before, once more from the first.
    ///
    /// # Errors
    /// As for [`Opened::new`].
    pub fn again(secrets: &Secrets, from: R, len: u64, files: Vec<File>) -> Result<Self, Unopened> {
        let Begun { mut opener, said } = Begun::new(secrets, from, len)?;
        opener.give(said, |_| Ok(()))?;
        Ok(Self {
            opener,
            manifest: Manifest::default(),
            files,
            read: 0,
        })
    }

    /// What it says, given out once. Its files are still read after that.
    pub fn take_manifest(&mut self) -> Manifest {
        std::mem::take(&mut self.manifest)
    }

    /// Writes the next file of the manifest to `to`, and says which it was; `None` after the last.
    /// What was written is to be kept only when this succeeds.
    ///
    /// # Errors
    /// The bytes are not what was sealed, or nothing can be written.
    pub fn next_file(&mut self, to: &mut impl Write) -> Result<Option<&File>, Unopened> {
        let Some(told) = self.files.get(self.read) else {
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
