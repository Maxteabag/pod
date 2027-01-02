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

    /// Only what the organization has as well: nobody hears when it fails.
    pub fn write(&self, path: PathBuf, text: String) {
        self.run(move || {
            if let Err(error) = write(&path, text.as_bytes(), false) {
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
        unwritten(&error)
    })
}

fn unwritten(error: &io::Error) -> OrgFailure {
    eprintln!("Teammates: a file to send was not kept: {}", error.kind());
    OrgFailure::not_kept()
}

/// What has not become the file it is for yet, by the end of its name.
const HALVES: [&str; 2] = ["new", "now"];

/// Whole or not at all. `lasts` when it must be there also after the power
/// went.
pub(super) fn write(path: &Path, bytes: &[u8], lasts: bool) -> io::Result<()> {
    write_by(&path.with_extension(HALVES[0]), path, bytes, lasts)
}

/// The same, and not in the order things were asked for: the thread may be
/// writing to this file too, and what was asked of it before is older.
pub(super) fn write_now(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_by(&path.with_extension(HALVES[1]), path, bytes, false)
}

fn write_by(half: &Path, path: &Path, bytes: &[u8], lasts: bool) -> io::Result<()> {
    folder_of(path)?;
    whole(half, path, |file| {
        file.write_all(bytes)?;
        if lasts { file.sync_all() } else { Ok(()) }
    })
}

/// A half of it takes the room that is missing, so it goes when this fails.
fn whole(half: &Path, path: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let filled = private_options().create(true).truncate(true).open(half).and_then(|mut file| fill(&mut file));
    let done = filled.and_then(|()| fs::rename(half, path));
    if done.is_err() {
        let _ = fs::remove_file(half);
    }
    done
}

/// What an app that ended in the middle of it left behind.
pub(super) fn remove_halves(folder: &Path) {
    for path in all(folder, "") {
        if path.extension().is_some_and(|end| HALVES.iter().any(|half| end == *half)) {
            remove(&path);
        }
    }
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

/// Everything in `folder` whose name begins with `start`.
pub(super) fn all(folder: &Path, start: &str) -> Vec<PathBuf> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    files.filter(|file| file.file_name().to_string_lossy().starts_with(start)).map(|file| file.path()).collect()
}

/// All of that but for these.
pub(super) fn remove_all(folder: &Path, start: &str, keep: &[PathBuf]) {
    for path in all(folder, start).iter().filter(|path| !keep.contains(path)) {
        remove(path);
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
    let kept = folder_of(to).and_then(|()| {
        whole(&to.with_extension(HALVES[0]), to, |copy| {
            io::copy(&mut file.take(most), copy)?;
            copy.sync_all()
        })
    });
    kept.map_err(|error| unwritten(&error))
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

    /// Something else stands where the file is to be.
    #[test]
    fn what_cannot_be_written_says_so_and_leaves_no_half_behind() {
        let folder = std::env::temp_dir().join(format!("teammates-full-{}", uuid::Uuid::new_v4()));
        let to = folder.join("kept");
        fs::create_dir_all(to.join("in the way")).unwrap();
        fs::write(folder.join("notes.txt"), "0123456789").unwrap();
        assert!(copy(&folder.join("notes.txt"), &to, 10).unwrap_err().is("not_kept"));
        assert!(keep(&to, b"said aloud", 10).unwrap_err().is("not_kept"));
        assert!(write(&to, b"one", true).is_err() && write_now(&to, b"two").is_err());
        assert_eq!(all(&folder, "").len(), 2, "{:?}", all(&folder, ""));
        assert!(write_now(&folder.join("new/a.json"), b"first").is_ok(), "also where there is no folder yet");
        // As an app leaves it that ended in the middle.
        fs::write(folder.join("new/a.now"), "fi").unwrap();
        fs::write(folder.join("new/b.new"), "se").unwrap();
        remove_halves(&folder.join("new"));
        assert_eq!(all(&folder.join("new"), ""), [folder.join("new/a.json")]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_is_asked_for_is_done_in_order_and_all_of_it() {
        let folder = std::env::temp_dir().join(format!("teammates-order-{}", uuid::Uuid::new_v4()));
        let disk = Disk::new();
        for number in 0..50 {
            disk.write(folder.join("a.json"), number.to_string());
        }
        disk.write(folder.join("picture-1-a"), "old".into());
        disk.write(folder.join("picture-1-b"), "new".into());
        disk.write(folder.join("picture-2-a"), "somebody else".into());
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
