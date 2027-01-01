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
/// For how long a file has its room after something of it came. Those that somebody forgot must not
/// keep out everybody else.
const WAITS_FOR: Duration = Duration::from_secs(3600);
/// And for how long before that. Nobody may mean to send it.
const BEGINS_IN: Duration = Duration::from_secs(5 * 60);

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
    /// Until when it has its room. It stays known after that, for to ask again gives it no more.
    until: Instant,
}

impl Coming {
    fn has_room(&self) -> bool {
        Instant::now() < self.until
    }

    fn left(&self) -> u64 {
        self.bytes.saturating_sub(self.arrived)
    }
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

    /// Those that are on their way, by their names.
    fn coming(&self) -> MutexGuard<'_, HashMap<String, Coming>> {
        self.coming.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is free, and how much of that has to stay free.
    fn free(&self) -> io::Result<(u64, u64)> {
        let disk = rustix::fs::statvfs(&self.dir)?;
        let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
        let stays = stays_free(bytes(disk.f_blocks), self.largest);
        Ok((bytes(disk.f_bavail), stays))
    }

    /// Fails where there is no room for what has not arrived of a file. One that is new has that
    /// room from now on, until it can be expected to come.
    pub fn promise(&self, name: &str, bytes: u64, arrived: u64) -> io::Result<()> {
        let mut coming = self.coming();
        if !coming.get(name).is_some_and(Coming::has_room) {
            let (free, stays) = self.free()?;
            let left = bytes.saturating_sub(arrived);
            check(left, free, stays + promised(&coming))?;
        }
        let new = Coming {
            bytes,
            arrived,
            until: Instant::now() + BEGINS_IN,
        };
        coming.entry(name.to_string()).or_insert(new).arrived = arrived;
        Ok(())
    }

    /// Fails where there is no room for these bytes of a file. One that was promised it may use up
    /// some of what stays free. That is where a backup has its copy, and it would stop files that
    /// had their room before. One that lost its room has it again with these, if all of it fits.
    pub fn take(&self, name: &str, arrived: u64, more: u64) -> io::Result<()> {
        let mut coming = self.coming();
        let (free, stays) = self.free()?;
        let end = arrived + more;
        match coming.get(name) {
            Some(file) if file.has_room() && end <= file.bytes => check(more, free, stays / 4)?,
            file => {
                let left = file.map_or(0, Coming::left);
                check(more.max(left), free, stays + promised(&coming))?;
            }
        }
        if let Some(file) = coming.get_mut(name) {
            file.arrived = end;
            file.until = Instant::now() + WAITS_FOR;
        }
        Ok(())
    }

    /// It is whole, or nothing more of it comes.
    pub fn release(&self, name: &str) {
        self.coming().remove(name);
    }
}

/// What is still to come of all those that have their room.
fn promised(coming: &HashMap<String, Coming>) -> u64 {
    let have_room = coming.values().filter(|file| file.has_room());
    have_room.map(Coming::left).sum()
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
