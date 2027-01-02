//! The disk that the files are on. Each is promised its room when it begins, beside all those that
//! have begun before it. Otherwise several could begin that do not all fit, and none of them would
//! get to its end.
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

const GIB: u64 = 1024 * 1024 * 1024;
/// For how long a file has its room while nothing of it comes. Those that somebody began and forgot
/// must not keep out everybody else.
const WAITS_FOR: Duration = Duration::from_secs(3600);

/// What stays free on a disk of this size: a gigabyte for the database, and as much as the largest
/// file has, for a backup may copy one after the other onto the same disk. On a small disk it is a
/// tenth of it.
fn stays_free(disk: u64, largest: u64) -> u64 {
    largest.saturating_add(GIB).min(disk / 10)
}

/// A file on its way in.
struct Coming {
    /// How long it is going to be. One that did not say so was promised nothing.
    bytes: u64,
    arrived: u64,
    /// When something of it came last.
    at: Instant,
}

pub(super) struct Disk {
    dir: PathBuf,
    /// How large a file may be.
    largest: u64,
    coming: Mutex<HashMap<String, Coming>>,
}

impl Disk {
    pub fn new(dir: PathBuf, largest: u64) -> Self {
        Self {
            dir,
            largest,
            coming: Mutex::default(),
        }
    }

    /// Those that still have their room, by their names.
    fn coming(&self) -> MutexGuard<'_, HashMap<String, Coming>> {
        let mut coming = self.coming.lock().unwrap_or_else(PoisonError::into_inner);
        coming.retain(|_, file| file.at.elapsed() < WAITS_FOR);
        coming
    }

    /// What is free, and how much of that has to stay free.
    fn free(&self) -> io::Result<(u64, u64)> {
        let disk = rustix::fs::statvfs(&self.dir)?;
        let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
        let stays = stays_free(bytes(disk.f_blocks), self.largest);
        Ok((bytes(disk.f_bavail), stays))
    }

    /// Promises a file the room for what has not arrived of it, unless it has that already.
    pub fn promise(&self, name: &str, bytes: u64, arrived: u64) -> io::Result<()> {
        let mut coming = self.coming();
        if !coming.contains_key(name) {
            let (free, stays) = self.free()?;
            let left = bytes.saturating_sub(arrived);
            check(left, free, stays + promised(&coming))?;
        }
        let at = Instant::now();
        let file = Coming { bytes, arrived, at };
        coming.insert(name.to_string(), file);
        Ok(())
    }

    /// Fails where there is no room for these bytes of a file. One that was promised it may use up
    /// some of what stays free. That is where a backup has its copy, and it would stop files that
    /// had their room before.
    pub fn take(&self, name: &str, arrived: u64, more: u64) -> io::Result<()> {
        let mut coming = self.coming();
        let (free, stays) = self.free()?;
        let arrived = arrived + more;
        let file = coming.get(name);
        let others = if file.is_some_and(|file| arrived <= file.bytes) {
            stays / 4
        } else {
            stays + promised(&coming)
        };
        check(more, free, others)?;
        if let Some(file) = coming.get_mut(name) {
            file.arrived = arrived;
            file.at = Instant::now();
        }
        Ok(())
    }

    /// It is whole, or nothing more of it comes.
    pub fn release(&self, name: &str) {
        self.coming().remove(name);
    }
}

/// What is still to come of all of them.
fn promised(coming: &HashMap<String, Coming>) -> u64 {
    let left = |file: &Coming| file.bytes.saturating_sub(file.arrived);
    coming.values().map(left).sum()
}

fn check(more: u64, free: u64, others: u64) -> io::Result<()> {
    if more > free.saturating_sub(others) {
        return Err(ErrorKind::StorageFull.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_and_the_database_keep_their_room() {
        let sizes = [(200, 1, 2), (200, 4, 5), (20, 1, 2), (10, 1, 1), (10, 4, 1)];
        for (disk, largest, free) in sizes {
            let stays = stays_free(disk * GIB, largest * GIB);
            assert_eq!(stays, free * GIB, "{disk} GiB, files of {largest}");
        }
    }
}
