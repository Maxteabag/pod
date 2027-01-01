//! The files of an organization. Each is kept once, under the SHA-256 of its bytes, in a directory
//! that only the server opens. A name is made of the hash the server computed, never of anything
//! that a client sent.
use crate::crypto::hex_encode;
use crate::ApiError;
use ring::digest::{Context, SHA256};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

const MIB: u64 = 1024 * 1024;
/// What stays free on the disk for everything else, the database first of all. On a small disk it
/// is a twentieth of it.
const STAYS_FREE: u64 = 1024 * MIB;

/// How much of an upload is in the memory on its way to the disk. There may be many at once.
const ON_ITS_WAY: usize = 64 * 1024;
const PART: &str = "part";
/// An upload that nothing was added to for this long has been abandoned.
const ABANDONED: Duration = Duration::from_secs(3600);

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

/// Fails where so much more would leave the disk too little for everything else.
fn check_disk(dir: &Path, more: u64) -> io::Result<()> {
    let disk = rustix::fs::statvfs(dir)?;
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    let all = disk.f_blocks.saturating_mul(disk.f_frsize);
    if more > free.saturating_sub(STAYS_FREE.min(all / 20)) {
        return Err(ErrorKind::StorageFull.into());
    }
    Ok(())
}

pub struct MediaStore {
    root: PathBuf,
    temporary: bool,
}

impl MediaStore {
    /// The files that belong to the database in this directory.
    pub(crate) fn open(data_dir: &Path) -> io::Result<Self> {
        let root = data_dir.join("media");
        clear_abandoned(&root)?;
        Ok(Self {
            root,
            temporary: false,
        })
    }

    /// For a database in memory: gone when that is.
    pub(crate) fn temporary() -> Self {
        let name = format!("pod-org-media-{}", uuid::Uuid::new_v4().simple());
        Self {
            root: std::env::temp_dir().join(name),
            temporary: true,
        }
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
        check_disk(&self.root, length.unwrap_or_default())?;
        let name = uuid::Uuid::new_v4().simple().to_string();
        let part = Part(self.root.join(name).with_extension(PART));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = File::from_std(options.open(&part.0)?);
        file.set_max_buf_size(ON_ITS_WAY);
        Ok(Upload {
            dir: self.root.clone(),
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
        fs::rename(&received.part.0, &path)?;
        #[cfg(unix)]
        for dir in [dir, &self.root] {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    /// Takes a file off the disk. The caller has the writer reserved and has seen that nothing
    /// names it any more, so nobody is putting the same bytes there at this moment.
    pub fn remove(&self, sha256: &str) -> io::Result<()> {
        match fs::remove_file(self.path(sha256)) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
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

/// The name of a file on its way in. The file goes with it, unless it got its own name before.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct Upload {
    dir: PathBuf,
    part: Part,
    file: File,
    hash: Context,
    pub size_bytes: u64,
}

/// A whole file that has no name yet.
pub struct Received {
    part: Part,
    pub sha256: String,
    pub size_bytes: u64,
}

impl Received {
    /// What is in it, for somebody who makes something else of it.
    pub fn read(&self) -> io::Result<Vec<u8>> {
        fs::read(&self.part.0)
    }
}

impl Upload {
    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        // It may have said nothing of its length, and others come in beside it.
        check_disk(&self.dir, bytes.len() as u64)?;
        self.hash.update(bytes);
        self.size_bytes += bytes.len() as u64;
        self.file.write_all(bytes).await
    }

    /// The file is on the disk when this returns.
    pub async fn finish(mut self) -> io::Result<Received> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        Ok(Received {
            part: self.part,
            sha256: hex_encode(self.hash.finish().as_ref()),
            size_bytes: self.size_bytes,
        })
    }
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
}
