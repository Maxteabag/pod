//! Whole files on disk: one file for each name, in a directory named after the first two
//! characters of the name, so that no directory grows without bound.
//!
//! A file is written beside its place under a name nothing reads, forced to disk, moved
//! into place, and the directory is forced to disk after it: when `put` returns, the file is
//! there after a crash, and it is whole. What was being written when the process died stays
//! beside its place, is never read, and is removed when the store is next opened.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use clarp_ports::blobs::{BlobEngine, Blobs, is_name, not_a_name};
use clarp_ports::kv::StoreError;
use sha2::{Digest, Sha256};

/// How a file that is still being written ends. No name a store takes begins with a dot,
/// and every file in the making does.
const PART: &str = ".part";

#[derive(Debug, Default, Clone, Copy)]
pub struct FileBlobs;

impl FileBlobs {
    pub fn new() -> Self {
        Self
    }
}

/// Returns the sharded on-disk path for a valid blob name beneath `root`.
pub fn blob_path(root: &Path, name: &str) -> Option<PathBuf> {
    if !is_name(name) {
        return None;
    }
    Some(root.join(Directory::shard_prefix(name)).join(name))
}

/// Opens a content-addressed blob file once, verifying it is a regular file of `expected_len`
/// bytes and seeking once to `offset` when non-zero. Returns `Ok(None)` when absent or when the
/// length does not match (so callers can fall back to the `Blobs` trait cleanly).
pub fn open_verified(path: &Path, expected_len: u64, offset: u64) -> io::Result<Option<File>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != expected_len {
        return Ok(None);
    }
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    Ok(Some(file))
}

/// Reads up to `want` bytes from an already-open blob file starting at `offset` without
/// reopening the file.
pub fn read_range_from_file(file: &mut File, offset: u64, want: usize) -> io::Result<Vec<u8>> {
    if want == 0 {
        return Ok(Vec::new());
    }
    #[cfg(unix)]
    {
        let mut part = vec![0u8; want];
        let mut filled = 0;
        while filled < want {
            match file.read_at(&mut part[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        part.truncate(filled);
        Ok(part)
    }
    #[cfg(not(unix))]
    {
        let mut part = Vec::with_capacity(want);
        file.seek(SeekFrom::Start(offset))?;
        Read::by_ref(file)
            .take(want as u64)
            .read_to_end(&mut part)?;
        Ok(part)
    }
}

fn failed(what: &Path, error: &io::Error) -> StoreError {
    StoreError(format!("{}: {error}", what.display()))
}

impl BlobEngine for FileBlobs {
    fn name(&self) -> &'static str {
        "files"
    }

    fn open(&self, path: &Path) -> Result<Arc<dyn Blobs>, StoreError> {
        fs::create_dir_all(path).map_err(|error| failed(path, &error))?;
        let store = Directory {
            root: path.to_path_buf(),
            written: AtomicU64::new(0),
            known_shards: RwLock::new(HashSet::new()),
        };
        store.sweep();
        Ok(Arc::new(store))
    }
}

struct Directory {
    root: PathBuf,
    /// How many files this store has begun to write: no two are written under one name.
    written: AtomicU64,
    /// Shard subdirectories already known to exist on disk, avoiding repeated `stat` calls.
    known_shards: RwLock<HashSet<String>>,
}

impl Directory {
    fn shard_prefix(name: &str) -> &str {
        match name.char_indices().nth(2) {
            Some((idx, _)) => &name[..idx],
            None => name,
        }
    }

    /// Where the file with this name lies.
    fn place(&self, name: &str) -> PathBuf {
        self.root.join(Self::shard_prefix(name)).join(name)
    }

    /// The name a file of this process is written under before it is moved into place.
    fn in_the_making(&self, name: &str) -> String {
        let count = self.written.fetch_add(1, Ordering::Relaxed);
        format!(".{name}.{}-{count}{PART}", std::process::id())
    }

    /// Removes what a process that is gone left half written. What this process is writing
    /// is left alone.
    fn sweep(&self) {
        let ours = format!(".{}-", std::process::id());
        let Ok(shards) = fs::read_dir(&self.root) else {
            return;
        };
        let mut existing = HashSet::new();
        for shard in shards.flatten() {
            let shard_path = shard.path();
            let Ok(files) = fs::read_dir(&shard_path) else {
                continue;
            };
            if let Some(shard_name) = shard.file_name().to_str() {
                existing.insert(shard_name.to_owned());
            }
            for file in files.flatten() {
                let raw_name = file.file_name();
                // Fast skip: normal blob names never start with '.'.
                if !raw_name.as_encoded_bytes().starts_with(b".") {
                    continue;
                }
                let name = raw_name.to_string_lossy();
                if name.ends_with(PART) && !name.contains(&ours) {
                    // Best effort: a leftover that stays is in nobody's way.
                    let _ = fs::remove_file(file.path());
                }
            }
        }
        if !existing.is_empty() {
            self.known_shards
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(existing);
        }
    }

    fn ensure_shard(&self, shard: &str, dir: &Path) -> io::Result<()> {
        if self
            .known_shards
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(shard)
        {
            return Ok(());
        }
        if !dir.is_dir() {
            fs::create_dir_all(dir)?;
            // The directory itself has to be there after a crash, too.
            File::open(&self.root)?.sync_all()?;
        }
        self.known_shards
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(shard.to_owned());
        Ok(())
    }

    fn write(&self, name: &str, bytes: &[u8], place: &Path) -> io::Result<()> {
        let no_parent = || io::Error::new(ErrorKind::InvalidInput, "a file has a directory");
        let dir = place.parent().ok_or_else(no_parent)?;
        let shard = Self::shard_prefix(name);
        self.ensure_shard(shard, dir)?;
        let mut recreated = false;
        let (part, mut file) = loop {
            let part = dir.join(self.in_the_making(name));
            match File::create_new(&part) {
                Ok(file) => break (part, file),
                // Independently opened stores in one process share a PID.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) if e.kind() == ErrorKind::NotFound && !recreated => {
                    // The shard may have been removed since the directory scan.
                    self.known_shards
                        .write()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(shard);
                    self.ensure_shard(shard, dir)?;
                    recreated = true;
                }
                Err(e) => return Err(e),
            }
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_data());
        drop(file);
        if let Err(error) = written.and_then(|()| fs::rename(&part, place)) {
            let _ = fs::remove_file(&part);
            return Err(error);
        }
        // The staging name is available to other writers after the rename.
        // A failed directory sync no longer gives us anything to unlink.
        File::open(dir)?.sync_all()
    }
}

/// Repair a damaged content-addressed file only from bytes that prove their
/// name. Ordinary named blobs keep their original first-write semantics.
/// Check HTML in full even when sizes agree. Large media only needs a stat
/// on the normal duplicate-upload path.
fn needs_write(place: &Path, name: &str, bytes: &[u8]) -> io::Result<bool> {
    let metadata = match fs::metadata(place) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidData, "expected a file"));
    }
    let digest = name.split_once('.').map_or(name, |(prefix, _)| prefix);
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(false);
    }
    if metadata.len() == bytes.len() as u64
        && (!name.ends_with(".html") || same_bytes(File::open(place)?, bytes)?)
    {
        return Ok(false);
    }
    Ok(format!("{:x}", Sha256::digest(bytes)) == digest)
}

fn same_bytes(mut file: File, bytes: &[u8]) -> io::Result<bool> {
    let mut buffer = [0_u8; 16 * 1024];
    for chunk in bytes.chunks(buffer.len()) {
        let part = &mut buffer[..chunk.len()];
        file.read_exact(part)?;
        if part != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Blobs for Directory {
    fn names_with_prefix(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        if prefix.len() < 2 || !is_name(prefix) {
            return Err(not_a_name(prefix));
        }
        let dir = self.root.join(&prefix[..2]);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(failed(&dir, &e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| failed(&dir, &e))?;
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(prefix)
                && is_name(name)
            {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    fn remove(&self, name: &str) -> Result<(), StoreError> {
        if !is_name(name) {
            return Err(not_a_name(name));
        }
        let file = self.place(name);
        match fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(failed(&file, &e)),
        }
    }

    fn put(&self, name: &str, bytes: &[u8]) -> Result<(), StoreError> {
        if !is_name(name) {
            return Err(not_a_name(name));
        }
        let place = self.place(name);
        if !needs_write(&place, name, bytes).map_err(|error| failed(&place, &error))? {
            return Ok(());
        }
        self.write(name, bytes, &place)
            .map_err(|error| failed(&place, &error))
    }

    fn len(&self, name: &str) -> Result<Option<u64>, StoreError> {
        if !is_name(name) {
            return Ok(None);
        }
        let place = self.place(name);
        match fs::metadata(&place) {
            Ok(found) if found.is_file() => Ok(Some(found.len())),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(failed(&place, &error)),
        }
    }

    fn read(&self, name: &str, offset: u64, most: usize) -> Result<Vec<u8>, StoreError> {
        if !is_name(name) || most == 0 {
            return Ok(Vec::new());
        }
        let place = self.place(name);
        let mut file = match File::open(&place) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(&place, &error)),
        };
        let len = file
            .metadata()
            .map_err(|error| failed(&place, &error))?
            .len();
        if offset >= len {
            return Ok(Vec::new());
        }
        let want = usize::try_from(len.saturating_sub(offset))
            .unwrap_or(most)
            .min(most);
        read_range_from_file(&mut file, offset, want).map_err(|error| failed(&place, &error))
    }
}
pub mod diagnostics;
