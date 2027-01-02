//! The files of an organization. Each is kept once, under the SHA-256 of its bytes, in a directory
//! that only the server opens. A name is made of the hash the server computed, never of anything
//! that a client sent.
mod disk;

use crate::crypto::hex_encode;
use crate::ApiError;
use disk::Disk;
pub use disk::{Level, Room};
use ring::digest::{Context, SHA256};
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

const MIB: u64 = 1024 * 1024;
/// How much of an upload is in the memory on its way to the disk. There may be many at once.
const ON_ITS_WAY: usize = 64 * 1024;
const PART: &str = "part";
/// An upload that nothing was added to for this long has been abandoned.
const ABANDONED: Duration = Duration::from_secs(3600);
/// A file that comes in pieces is under this name until it is whole.
const PIECES: &str = "pieces";

/// How large a file may be, in bytes, as `POD_ORG_MAX_FILE_MIB` says it: a gigabyte where it says
/// nothing.
pub fn largest_file(said: Option<String>) -> Result<u64, ApiError> {
    let said = said.unwrap_or_default();
    let mib = match said.trim() {
        "" => Some(1024),
        said => said.parse::<u64>().ok().filter(|mib| *mib > 0),
    };
    mib.and_then(|mib| mib.checked_mul(MIB))
        .ok_or_else(|| ApiError::internal("POD_ORG_MAX_FILE_MIB is a number of MiB, such as 1024"))
}

/// Whether files go that nothing shows, as `POD_ORG_UNSHOWN_FILES` says it. They stay where it says
/// nothing.
pub fn deletes_unshown(said: Option<String>) -> Result<bool, ApiError> {
    match said.unwrap_or_default().trim() {
        "" | "keep" => Ok(false),
        "delete" => Ok(true),
        _ => Err(ApiError::internal(
            "POD_ORG_UNSHOWN_FILES is keep or delete",
        )),
    }
}

/// What has arrived of a file, as far as this server has seen it: the hash and the length.
type Seen = (Context, u64);

pub struct MediaStore {
    root: PathBuf,
    temporary: bool,
    disk: Arc<Disk>,
    /// Of the files that come in pieces. To read a large one again takes a small machine minutes.
    seen: Mutex<HashMap<String, Seen>>,
}

impl MediaStore {
    /// The files that belong to the database in this directory, and have so many bytes at most.
    pub(crate) fn open(data_dir: &Path, largest: u64) -> io::Result<Self> {
        let root = data_dir.join("media");
        clear_abandoned(&root)?;
        Ok(Self::at(root, false, largest))
    }

    /// For a database in memory: gone when that is.
    pub(crate) fn temporary(largest: u64) -> Self {
        let name = format!("pod-org-media-{}", uuid::Uuid::new_v4().simple());
        Self::at(std::env::temp_dir().join(name), true, largest)
    }

    fn at(root: PathBuf, temporary: bool, largest: u64) -> Self {
        Self {
            disk: Arc::new(Disk::new(root.clone(), largest)),
            root,
            temporary,
            seen: Mutex::default(),
        }
    }

    /// What the disk of the files has free. `None`: it does not say, or they are there only for as
    /// long as the server runs.
    pub fn room(&self) -> Option<Room> {
        self.disk.room().ok().filter(|_| !self.temporary)
    }

    fn path(&self, sha256: &str) -> PathBuf {
        self.root
            .join(sha256.get(..2).unwrap_or_default())
            .join(sha256)
    }

    /// Takes in a file, which may have said how long it is. It is made here and now: made in the
    /// background, it could come after the upload was given up, and stay.
    pub fn receive(&self, length: Option<u64>) -> io::Result<Upload> {
        private_dir(&self.root)?;
        let name = uuid::Uuid::new_v4().simple().to_string();
        self.disk.promise(&name, length.unwrap_or_default(), 0)?;
        let part = Part {
            path: self.root.join(&name).with_extension(PART),
            name,
            disk: self.disk.clone(),
        };
        let mut file = File::from_std(private_file().create_new(true).open(&part.path)?);
        file.set_max_buf_size(ON_ITS_WAY);
        Ok(Upload {
            part,
            file,
            hash: Context::new(&SHA256),
            size_bytes: 0,
        })
    }

    /// Gives a complete file its name, in place of whatever is there under it. It is the same
    /// file, unless that one was damaged.
    pub fn keep(&self, received: Received) -> io::Result<()> {
        let path = self.path(&received.sha256);
        let dir = path.parent().unwrap_or(&self.root);
        private_dir(dir)?;
        fs::rename(&received.path, &path)?;
        #[cfg(unix)]
        for dir in [dir, &self.root] {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    fn pieces(&self, id: &str) -> PathBuf {
        self.root.join(id).with_extension(PIECES)
    }

    fn seen(&self) -> MutexGuard<'_, HashMap<String, Seen>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fails where the disk has no room for the rest of a file that comes in pieces. A new one has
    /// that room from now on for some minutes, and with each piece for an hour. Nothing else makes
    /// the file that they go into: whoever asks this has the writer reserved, and has seen that it
    /// is still wanted.
    pub fn expect(&self, id: &str, bytes: u64) -> io::Result<()> {
        private_dir(&self.root)?;
        let arrived = self.arrived(id)?;
        self.disk.promise(id, bytes, arrived)?;
        if arrived == 0 {
            let mut options = private_file();
            options.append(true).create(true).open(self.pieces(id))?;
            self.seen()
                .insert(id.to_string(), (Context::new(&SHA256), 0));
        }
        Ok(())
    }

    /// How much is there of a file that comes in pieces.
    pub fn arrived(&self, id: &str) -> io::Result<u64> {
        match fs::metadata(self.pieces(id)) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(0),
            file => Ok(file?.len()),
        }
    }

    /// Adds what is new in these bytes, which begin at this place of the file. Two connections may
    /// bring the same ones at once, so each looks at what is there while no other adds anything.
    /// What is there is never written again: the file may have got its name by then, and be shown.
    pub fn add(&self, id: &str, from: u64, bytes: &[u8]) -> io::Result<()> {
        let mut file = match private_file().append(true).open(self.pieces(id)) {
            // It is whole by now, or nobody wants it any more.
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            file => file?,
        };
        file.lock()?;
        let there = file.metadata()?.len();
        let known = there
            .checked_sub(from)
            .and_then(|known| usize::try_from(known).ok());
        // They are all there already, or something before them is not.
        let Some(new) = known.and_then(|known| bytes.get(known..)) else {
            return Ok(());
        };
        self.disk.take(id, there, new.len() as u64)?;
        file.write_all(new)?;
        if let Some((hash, length)) = self.seen().get_mut(id) {
            if *length == there {
                hash.update(new);
                *length += new.len() as u64;
            }
        }
        Ok(())
    }

    /// A file that has come in pieces, for [`Self::keep`]. It is on the disk when this returns.
    pub fn whole(&self, id: &str) -> io::Result<Received> {
        let path = self.pieces(id);
        let mut file = fs::File::open(&path)?;
        // Whoever asks a second time waits until the first has kept it, and finds it gone.
        file.lock()?;
        let size_bytes = fs::metadata(&path)?.len();
        file.sync_all()?;
        let seen = self.seen().get(id).cloned();
        let hash = match seen.filter(|(_, length)| *length == size_bytes) {
            Some((hash, _)) => hash,
            // Some of it came before the server was started.
            None => hash_of(&mut file)?,
        };
        Ok(Received {
            path,
            _part: None,
            _pieces: Some(file),
            sha256: hex_encode(hash.finish().as_ref()),
            size_bytes,
        })
    }

    /// Takes away what came of a file of which no more is wanted.
    pub fn give_up(&self, id: &str) -> io::Result<()> {
        self.seen().remove(id);
        self.disk.release(id);
        delete(&self.pieces(id))
    }

    /// Takes a file off the disk. The caller has the writer reserved and has seen that nothing
    /// names it any more, so nobody is putting the same bytes there at this moment.
    pub fn remove(&self, sha256: &str) -> io::Result<()> {
        delete(&self.path(sha256))
    }

    /// Fails where the file is missing or is not whole.
    pub async fn read(&self, sha256: &str, size_bytes: u64) -> io::Result<File> {
        let file = File::open(self.path(sha256)).await?;
        if file.metadata().await?.len() != size_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "the file is damaged",
            ));
        }
        Ok(file)
    }
}

impl Drop for MediaStore {
    fn drop(&mut self) {
        if self.temporary {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// A file on its way in. It goes with this, unless it got its own name before, and its room on the
/// disk is for others then.
struct Part {
    path: PathBuf,
    name: String,
    disk: Arc<Disk>,
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        self.disk.release(&self.name);
    }
}

pub struct Upload {
    part: Part,
    file: File,
    hash: Context,
    pub size_bytes: u64,
}

/// A whole file that has no name yet.
pub struct Received {
    path: PathBuf,
    /// One that came at once goes with this.
    _part: Option<Part>,
    /// One that came in pieces stays, and can be tried again. Until this is closed, nobody else
    /// touches it.
    _pieces: Option<fs::File>,
    pub sha256: String,
    pub size_bytes: u64,
}

impl Received {
    /// What is in it, for somebody who makes something else of it.
    pub fn read(&self) -> io::Result<Vec<u8>> {
        fs::read(&self.path)
    }
}

impl Upload {
    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let (part, more) = (&self.part, bytes.len() as u64);
        part.disk.take(&part.name, self.size_bytes, more)?;
        self.hash.update(bytes);
        self.size_bytes += more;
        self.file.write_all(bytes).await
    }

    /// The file is on the disk when this returns.
    pub async fn finish(mut self) -> io::Result<Received> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        Ok(Received {
            path: self.part.path.clone(),
            _part: Some(self.part),
            _pieces: None,
            sha256: hex_encode(self.hash.finish().as_ref()),
            size_bytes: self.size_bytes,
        })
    }
}

fn hash_of(file: &mut fs::File) -> io::Result<Context> {
    let mut hash = Context::new(&SHA256);
    let mut bytes = vec![0; ON_ITS_WAY];
    loop {
        match file.read(&mut bytes)? {
            0 => return Ok(hash),
            count => hash.update(&bytes[..count]),
        }
    }
}

/// It may be gone already.
fn delete(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// How a file is opened that only the server reads.
fn private_file() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Clears up after a server that was killed. Another one on the same data may be taking a file in
/// at this moment, and that file is left alone.
fn clear_abandoned(root: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(root) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|end| end != PART) {
            continue;
        }
        // Where it is gone by now, somebody else has seen to it.
        let written = fs::metadata(&path).and_then(|file| file.modified());
        if written.is_ok_and(|at| at.elapsed().is_ok_and(|idle| idle > ABANDONED)) {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_as_large_as_the_operator_says() {
        let most = |said: &str| largest_file(Some(said.to_string()));
        for (said, mib) in [("", 1024), (" ", 1024), ("75", 75), (" 4096 ", 4096)] {
            assert_eq!(most(said).unwrap(), mib * MIB);
        }
        assert_eq!(largest_file(None).unwrap(), 1024 * MIB);
        for wrong in ["1 GiB", "0", "-1", "1.5", "99999999999999"] {
            assert!(most(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn files_go_only_where_the_operator_says_so() {
        let goes = |said: &str| deletes_unshown(Some(said.to_string()));
        for (said, expected) in [("", false), ("keep", false), (" delete ", true)] {
            assert_eq!(goes(said).unwrap(), expected, "{said}");
        }
        assert!(!deletes_unshown(None).unwrap());
        for wrong in ["true", "Delete", "7"] {
            assert!(goes(wrong).is_err(), "{wrong}");
        }
    }
}
