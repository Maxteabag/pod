//! What this computer keeps of teammates is written and read on a thread of
//! its own, in the order it was asked for. Only the person can open it.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};

use clarp_core::dirs::private_options;
use clarp_core::org_client::OrgFailure;

type Job = Box<dyn FnOnce() + Send>;

pub(super) struct Disk(Sender<Job>);

impl Disk {
    pub fn new() -> Self {
        let (ask, jobs) = channel::<Job>();
        let thread = std::thread::Builder::new().name("teammates".into());
        if let Err(error) = thread.spawn(move || jobs.into_iter().for_each(|job| job())) {
            eprintln!("Teammates: nothing is saved on this computer: {error}");
        }
        Self(ask)
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let _ = self.0.send(Box::new(job));
    }

    /// Until everything that was asked for is done.
    pub fn flush(&self) {
        let (done, all) = channel::<()>();
        self.run(move || drop(done));
        let _ = all.recv();
    }

    /// `lasts` when it must be there also after the power went.
    pub fn write(&self, path: PathBuf, text: String, lasts: bool) {
        self.run(move || {
            if let Err(error) = write(&path, text.as_bytes(), lasts) {
                eprintln!("Teammates: a file was not saved: {error}");
            }
        });
    }

    pub fn remove(&self, path: PathBuf) {
        self.run(move || remove(&path));
    }
}

/// What is no file yet is kept as one until it is sent.
pub(super) fn keep(to: &Path, bytes: &[u8], most: u64) -> Result<(), OrgFailure> {
    if bytes.len() as u64 > most {
        return Err(OrgFailure::too_large());
    }
    write(to, bytes, true).map_err(|error| {
        eprintln!("Teammates: a file to send was not kept: {}", error.kind());
        OrgFailure::no_file()
    })
}

/// Whole or not at all.
pub(super) fn write(path: &Path, bytes: &[u8], lasts: bool) -> io::Result<()> {
    folder_of(path)?;
    let new = path.with_extension("new");
    let mut file = private_options().create(true).truncate(true).open(&new)?;
    file.write_all(bytes)?;
    if lasts {
        file.sync_all()?;
    }
    drop(file);
    fs::rename(&new, path)
}

fn folder_of(path: &Path) -> io::Result<()> {
    let Some(folder) = path.parent().filter(|folder| !folder.is_dir()) else { return Ok(()) };
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(folder)
}

/// A file or a folder. One that is not there is as good as removed.
pub(super) fn remove(path: &Path) {
    let gone = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    if let Err(error) = gone && error.kind() != io::ErrorKind::NotFound {
        eprintln!("Teammates: a saved file was not removed: {error}");
    }
}

/// Everything in `folder` whose name begins with `start`, but for these.
pub(super) fn remove_all(folder: &Path, start: &str, keep: &[PathBuf]) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with(start) && !keep.contains(&path) {
            remove(&path);
        }
    }
}

/// Everything in `root` but for these.
pub(super) fn sweep(root: &Path, keep: &[PathBuf]) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if !keep.contains(&entry.path()) {
            remove(&entry.path());
        }
    }
}

/// Takes a copy of a file that is to be sent, as it is now: all of it or
/// nothing. One that is over `most` bytes is not taken, and none without any.
pub(super) fn copy(from: &Path, to: &Path, most: u64) -> Result<(), OrgFailure> {
    let unread = |error: io::Error| {
        eprintln!("Teammates: a file to send could not be copied: {}", error.kind());
        OrgFailure::no_file()
    };
    let file = File::open(from).map_err(unread)?;
    let known = file.metadata().map_err(unread)?;
    if !known.is_file() || known.len() == 0 {
        return Err(OrgFailure::no_file());
    }
    if known.len() > most {
        return Err(OrgFailure::too_large());
    }
    folder_of(to).map_err(unread)?;
    let new = to.with_extension("new");
    let mut copy = private_options().create(true).truncate(true).open(&new).map_err(unread)?;
    io::copy(&mut file.take(most), &mut copy).map_err(unread)?;
    copy.sync_all().map_err(unread)?;
    drop(copy);
    fs::rename(&new, to).map_err(unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_the_file_as_it_was_and_never_one_that_is_too_large() {
        let folder = std::env::temp_dir().join(format!("teammates-copy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&folder).unwrap();
        let (from, to) = (folder.join("notes.txt"), folder.join("kept/copy"));
        assert!(copy(&from, &to, 10).unwrap_err().is("file_missing"));
        fs::write(&from, "0123456789").unwrap();
        assert!(copy(&from, &to, 9).unwrap_err().is("media_too_large"));
        assert!(!to.exists());
        assert!(copy(&folder, &to, 10).unwrap_err().is("file_missing"), "a folder is no file");
        // Left behind by an app that stopped in the middle of it.
        fs::create_dir_all(folder.join("kept")).unwrap();
        fs::write(folder.join("kept/copy.new"), "012").unwrap();
        copy(&from, &to, 10).unwrap();
        fs::write(&from, "changed").unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "0123456789");
        assert_eq!(fs::read_dir(folder.join("kept")).unwrap().count(), 1, "nothing half made is left");
        fs::write(&from, "").unwrap();
        assert!(copy(&from, &folder.join("kept/empty"), 10).unwrap_err().is("file_missing"));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_is_asked_for_is_done_in_order_and_all_of_it() {
        let folder = std::env::temp_dir().join(format!("teammates-order-{}", uuid::Uuid::new_v4()));
        let disk = Disk::new();
        for number in 0..50 {
            disk.write(folder.join("a.json"), number.to_string(), number % 10 == 0);
        }
        disk.write(folder.join("picture-1-a"), "old".into(), false);
        disk.write(folder.join("picture-1-b"), "new".into(), false);
        disk.write(folder.join("picture-2-a"), "somebody else".into(), false);
        let (from, keep) = (folder.clone(), folder.join("picture-1-b"));
        disk.run(move || remove_all(&from, "picture-1-", &[keep]));
        disk.flush();
        assert_eq!(fs::read_to_string(folder.join("a.json")).unwrap(), "49");
        let mut left: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["a.json", "picture-1-b", "picture-2-a"]);
        disk.remove(folder.clone());
        disk.remove(folder.join("never there"));
        disk.flush();
        assert!(!folder.exists());
    }
}
