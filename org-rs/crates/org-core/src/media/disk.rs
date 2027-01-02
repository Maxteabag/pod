//! The disk that the files are on. Each is promised its room when it begins, beside all those that
//! have begun before it. Otherwise several could begin that do not all fit, and none of them would
//! get to its end.
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

const GIB: u64 = 1024 * 1024 * 1024;
/// For how long a file has its room after something of it came. Those that somebody forgot must not
/// keep out everybody else.
const WAITS_FOR: Duration = Duration::from_secs(3600);
/// And for how long before that. Nobody may mean to send it.
const BEGINS_IN: Duration = Duration::from_secs(5 * 60);

/// What is left all the same of what stays free, where something that had its room before is still to
/// come. That is where a backup has its copy, and it would stop what was begun before it.
fn left_to_begun(stays: u64) -> u64 {
    stays / 4
}

/// What stays free on a disk of this size: a gigabyte for the database, and as much as the largest
/// file has, for a backup may copy one after the other onto the same disk. On a small disk it is a
/// tenth of it.
fn stays_free(disk: u64, largest: u64) -> u64 {
    largest.saturating_add(GIB).min(disk / 10)
}

/// What a disk has free, and how much of that has to stay free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    disk: u64,
    size: u64,
    pub free: u64,
    pub stays: u64,
}

/// How little of it is left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Enough for now, and somebody has the time to make room.
    Low = 1,
    Full = 2,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Full => "full",
        }
    }
}

impl Room {
    /// Of the disk that this directory is on. It need not be there yet. `largest` is how large a
    /// file may be.
    pub fn at(dir: &Path, largest: u64) -> io::Result<Self> {
        let there = dir.ancestors().find(|dir| dir.exists());
        let disk = rustix::fs::statvfs(there.unwrap_or(dir))?;
        let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
        let size = bytes(disk.f_blocks);
        Ok(Self {
            disk: disk.f_fsid,
            size,
            free: bytes(disk.f_bavail),
            stays: stays_free(size, largest),
        })
    }

    pub fn shares_disk_with(&self, other: &Self) -> bool {
        self.disk == other.disk
    }

    /// `None`: there is enough.
    pub fn level(&self) -> Option<Level> {
        let soon = (self.size / 10).min(10 * GIB);
        if !self.has(0) {
            Some(Level::Full)
        } else if self.free <= self.stays + soon {
            Some(Level::Low)
        } else {
            None
        }
    }

    /// Whether so much fits beside what stays free. On a small disk it is enough if as much fits as
    /// stays free.
    pub fn has(&self, bytes: u64) -> bool {
        self.free > self.stays + bytes.min(self.stays)
    }

    /// Whether so much fits of what was begun while there was room for it.
    pub fn fits_begun(&self, bytes: u64) -> bool {
        self.free > left_to_begun(self.stays).saturating_add(bytes)
    }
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

    pub fn room(&self) -> io::Result<Room> {
        Room::at(&self.dir, self.largest)
    }

    /// Fails where there is no room for what has not arrived of a file. One that is new has that
    /// room from now on, until it can be expected to come.
    pub fn promise(&self, name: &str, bytes: u64, arrived: u64) -> io::Result<()> {
        let mut coming = self.coming();
        if !coming.get(name).is_some_and(Coming::has_room) {
            let Room { free, stays, .. } = self.room()?;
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
    /// some of what stays free. One that lost its room has it again with these, if all of it fits.
    pub fn take(&self, name: &str, arrived: u64, more: u64) -> io::Result<()> {
        let mut coming = self.coming();
        let Room { free, stays, .. } = self.room()?;
        let end = arrived + more;
        match coming.get(name) {
            Some(file) if file.has_room() && end <= file.bytes => {
                check(more, free, left_to_begun(stays))?;
            }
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

    fn room(size: u64, free: u64) -> Room {
        let stays = stays_free(size, GIB);
        Room {
            disk: 1,
            size,
            free,
            stays,
        }
    }

    #[test]
    fn there_is_room_for_what_fits_beside_what_stays_free() {
        let has = |free, bytes| room(1_000, free).has(bytes);
        assert!(has(101, 0) && !has(100, 0));
        assert!(has(131, 30) && !has(130, 30));
        // A small disk would never have room for what a large one has to have.
        assert!(has(201, 9_999) && !has(200, 9_999));
        assert!(!room(0, 0).has(0));
    }

    #[test]
    fn what_was_begun_may_take_some_of_what_stays_free() {
        let fits = |free, bytes| room(1_000, free).fits_begun(bytes);
        assert!(fits(26, 0) && !fits(25, 0));
        assert!(fits(426, 400) && !fits(425, 400));
        assert!(!room(0, 0).fits_begun(0));
    }

    /// On a large disk a tenth of it would be more than anybody has to hear of.
    #[test]
    fn a_disk_is_low_while_there_is_still_time_to_make_room() {
        for (size, full, low) in [(1_000, 100, 200), (400 * GIB, 2 * GIB, 12 * GIB)] {
            let level = |free| room(size, free).level();
            assert_eq!(level(full), Some(Level::Full));
            assert_eq!(level(full + 1), Some(Level::Low));
            assert_eq!(level(low), Some(Level::Low));
            assert_eq!(level(low + 1), None);
        }
    }
}
