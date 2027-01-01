//! What this Host writes down of the links it made and of those it opened.
//!
//! Each is a file only the Host's own user reads, since a link opens what it leads to. It is
//! written before anything is asked of the server, so that whatever breaks, the same thing is
//! asked again and not another.

use std::fs;
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use clarp_kernel::media::Asset;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::receiving::VERY_LARGE;
use crate::org::write_private;

/// The code of a full disk, and of one that fails otherwise.
pub(super) const DISK_FULL: &str = "disk_full";
const DISK: &str = "not_kept";

pub(super) fn disk(why: &io::Error) -> &'static str {
    match why.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DISK_FULL,
        _ => DISK,
    }
}

/// This much is left free for everything else on this computer.
const SPARE: u64 = 256 * 1024 * 1024;
/// So much is written between two looks at how much is left.
const LOOK_EVERY: u64 = 16 * 1024 * 1024;

/// How much more fits on the disk.
pub(super) type Free<'a> = &'a dyn Fn() -> io::Result<u64>;

/// Whether this much more fits, and what everything else needs beside it.
pub(super) fn room(free: Free<'_>, needed: u64) -> bool {
    // A disk that does not say how full it is says so when it is written to.
    !free().is_ok_and(|free| needed.saturating_add(SPARE) > free)
}

/// Writes only while there is room: what else this computer does may take it meanwhile, and the
/// Host's own books need some of it.
pub(super) struct WhileRoom<'a, W> {
    to: W,
    free: Free<'a>,
    since: u64,
}

impl<'a, W> WhileRoom<'a, W> {
    pub(super) fn new(to: W, free: Free<'a>) -> Self {
        let since = LOOK_EVERY;
        Self { to, free, since }
    }
}

impl<W: io::Write> io::Write for WhileRoom<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.since >= LOOK_EVERY {
            if !room(self.free, 0) {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.since = 0;
        }
        let written = self.to.write(bytes)?;
        self.since += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// Passes on what is written until this says to stop. It is asked each time: a slow line is not
/// waited for.
pub(super) struct Until<'a, W> {
    pub to: W,
    pub stops: &'a dyn Fn() -> bool,
}

impl<W: io::Write> io::Write for Until<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if (self.stops)() {
            return Err(io::Error::other("stopped"));
        }
        self.to.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// A link this Host made.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Sent {
    pub id: String,
    /// The whole link, with its key.
    pub url: String,
    /// What ends it, and asks how it stands.
    pub owner: String,
    pub artifact_id: String,
    /// The agent whose artifact it is. Where that one is deleted, the artifact is gone too.
    #[serde(default)]
    pub agent_id: String,
    /// The session of the agent that made it; empty where the user did.
    #[serde(default)]
    pub made_by: String,
    /// The question of an agent's that the user said yes to with it.
    #[serde(default)]
    pub asked: String,
    pub from_name: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub one_person: bool,
    /// How long it is sealed.
    pub bytes: u64,
    pub state: SentState,
    /// Why it failed, by its code.
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub taken: u64,
    #[serde(default)]
    pub received: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SentState {
    /// The sealed bytes are on their way to the server.
    Sending,
    Open,
    /// It was for one person, and somebody took it.
    Taken,
    Expired,
    Ended,
    Failed,
}

impl SentState {
    pub(super) fn over(self) -> bool {
        matches!(self, Self::Expired | Self::Ended | Self::Failed)
    }
}

/// A link that was opened here.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Received {
    /// What the apps know it by. It opens nothing.
    pub receipt_id: String,
    /// The id of the link.
    pub id: String,
    pub url: String,
    /// What this Host takes it with, and goes on with a download that broke.
    pub taker: String,
    pub state: ReceivedState,
    #[serde(default)]
    pub why: String,
    pub created_at: i64,
    /// How long it is sealed, once that is known, and how much of it is here.
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub here: u64,
    /// Chosen before it is filed, so that it is filed once.
    pub artifact_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub from_name: String,
    #[serde(default)]
    pub sent_at: i64,
    /// The user was told how large it is, and wants it.
    #[serde(default)]
    pub agreed: bool,
    /// The files that were put into the store for it, until it is in the library. Written down
    /// before the first of them is: they are taken back where it never gets there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stored: Vec<Stored>,
}

/// A file that is in the store for an artifact which is not in the library yet.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Stored {
    pub asset: Asset,
    /// Its bytes were not here before it came.
    pub is_new: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceivedState {
    Taking,
    Downloading,
    /// It is here, and so large that the user is asked before it is opened.
    Asks,
    /// It is in the library, and the server is still to be told so.
    Filed,
    Done,
    Failed,
    /// The user did not want it after all. With the same link it is asked for again.
    Stopped,
}

impl ReceivedState {
    /// Nothing goes on with it by itself.
    pub(super) fn rests(self) -> bool {
        matches!(self, Self::Asks | Self::Done | Self::Failed | Self::Stopped)
    }
}

/// Where all of it lies.
#[derive(Clone)]
pub(super) struct Place {
    dir: PathBuf,
    /// Held while a link's row is read and written again.
    writing: Arc<Mutex<()>>,
    /// Held while the files of what came are put into the library's store.
    storing: Arc<Mutex<()>>,
}

fn plain(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

impl Place {
    /// # Errors
    /// The folders cannot be made.
    pub(super) fn open(dir: &Path) -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt as _;
        for part in ["sent", "received"] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir.join(part))?;
        }
        Ok(Self {
            dir: dir.to_owned(),
            writing: Arc::default(),
            storing: Arc::default(),
        })
    }

    pub(super) fn storing(&self) -> MutexGuard<'_, ()> {
        self.storing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How much more fits on this disk.
    pub(super) fn free(&self) -> io::Result<u64> {
        let disk = rustix::fs::statvfs(&self.dir)?;
        Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
    }

    fn at(&self, part: &str, id: &str, extension: &str) -> io::Result<PathBuf> {
        if !plain(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self.dir.join(part).join(format!("{id}.{extension}")))
    }

    fn write<T: Serialize>(&self, part: &str, id: &str, row: &T) -> io::Result<()> {
        write_private(&self.at(part, id, "json")?, &serde_json::to_vec(row)?)
    }

    fn read<T: DeserializeOwned>(&self, part: &str, id: &str) -> Option<T> {
        let bytes = fs::read(self.at(part, id, "json").ok()?).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn all<T: DeserializeOwned>(&self, part: &str) -> Vec<T> {
        let Ok(files) = fs::read_dir(self.dir.join(part)) else {
            return Vec::new();
        };
        files
            .filter_map(|file| {
                let name = file.ok()?.file_name();
                self.read(part, name.to_str()?.strip_suffix(".json")?)
            })
            .collect()
    }

    pub(super) fn keep_sent(&self, row: &Sent) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.write("sent", &row.id, row)
    }

    /// Writes down how a link stands at the server, unless it is over or being ended here: what
    /// the server said before that is no news.
    pub(super) fn stands(&self, id: &str, now: impl FnOnce(&mut Sent)) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(before) = self.sent(id) else {
            return Ok(());
        };
        if before.state.over() || self.is_ending(id) {
            return Ok(());
        }
        let mut row = before.clone();
        now(&mut row);
        if row == before {
            return Ok(());
        }
        self.write("sent", id, &row)
    }

    pub(super) fn sent(&self, id: &str) -> Option<Sent> {
        self.read("sent", id)
    }

    pub(super) fn all_sent(&self) -> Vec<Sent> {
        self.all("sent")
    }

    pub(super) fn keep_received(&self, row: &Received) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.write("received", &row.receipt_id, row)
    }

    /// Writes down how far a receipt is, unless it was asked for anew meanwhile: that one is to
    /// become another artifact, and what was done for the one before is no news of it.
    pub(super) fn keep_going(&self, row: &Received) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.received(&row.receipt_id);
        if now.is_some_and(|now| now.artifact_id != row.artifact_id) {
            return Ok(());
        }
        self.write("received", &row.receipt_id, row)
    }

    /// Gives its artifact another id, unless it was asked for anew meanwhile.
    pub(super) fn rename(&self, row: &mut Received, artifact_id: String) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.received(&row.receipt_id);
        if now.is_none_or(|now| now.artifact_id != row.artifact_id) {
            return Err(io::Error::other("it was asked for anew"));
        }
        row.artifact_id = artifact_id;
        self.write("received", &row.receipt_id, row)
    }

    /// The user wants it however large it is. Answers how it stands then.
    pub(super) fn agree(&self, receipt_id: &str) -> io::Result<Option<Received>> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut row) = self.received(receipt_id) else {
            return Ok(None);
        };
        if row.state == ReceivedState::Asks {
            row.agreed = true;
            row.state = ReceivedState::Downloading;
            row.why.clear();
            self.write("received", receipt_id, &row)?;
        }
        Ok(Some(row))
    }

    /// Takes the yes to something very large back, so that the user is asked once more.
    pub(super) fn ask_again(&self, receipt_id: &str) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut row) = self.received(receipt_id) else {
            return Ok(());
        };
        row.agreed = false;
        row.state = ReceivedState::Asks;
        VERY_LARGE.clone_into(&mut row.why);
        self.write("received", receipt_id, &row)
    }

    /// A mark that the user does not want this receipt after all, apart from its row like the one
    /// of a link that is to end.
    fn unwanted(&self, receipt_id: &str) -> io::Result<PathBuf> {
        self.at("received", receipt_id, "stopping")
    }

    pub(super) fn is_stopping(&self, receipt_id: &str) -> bool {
        self.unwanted(receipt_id).is_ok_and(|mark| mark.exists())
    }

    pub(super) fn to_stop(&self, receipt_id: &str) -> io::Result<()> {
        write_private(&self.unwanted(receipt_id)?, b"")
    }

    pub(super) fn no_longer_to_stop(&self, receipt_id: &str) {
        gone(self.unwanted(receipt_id));
    }

    pub(super) fn received(&self, receipt_id: &str) -> Option<Received> {
        self.read("received", receipt_id)
    }

    pub(super) fn all_received(&self) -> Vec<Received> {
        self.all("received")
    }

    /// The artifact as it was when Share was pressed, until it is sealed.
    pub(super) fn snapshot(&self, id: &str) -> io::Result<PathBuf> {
        self.at("sent", id, "snapshot")
    }

    /// Writes one down, piece by piece, whole or not at all.
    pub(super) fn keep_snapshot(&self, id: &str, snapshot: &impl Serialize) -> io::Result<()> {
        let path = self.snapshot(id)?;
        let next = path.with_extension("snapshotting");
        let written = (|| {
            let file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&next)?;
            let mut out = io::BufWriter::new(&file);
            serde_json::to_writer(&mut out, snapshot)?;
            io::Write::flush(&mut out)?;
            file.sync_all()?;
            fs::rename(&next, &path)
        })();
        if written.is_err() {
            gone(Ok(next));
        }
        written
    }

    /// The sealed bytes, until the server has them all. Under this name they are whole.
    pub(super) fn sealed(&self, id: &str) -> io::Result<PathBuf> {
        self.at("sent", id, "sealed")
    }

    /// A mark that this link is to end and the server has not been told. It stands apart from the
    /// row: whoever asks for it never writes over what the sending just wrote, or the reverse.
    fn mark(&self, id: &str) -> io::Result<PathBuf> {
        self.at("sent", id, "ending")
    }

    pub(super) fn is_ending(&self, id: &str) -> bool {
        self.mark(id).is_ok_and(|mark| mark.exists())
    }

    pub(super) fn to_end(&self, id: &str) -> io::Result<()> {
        write_private(&self.mark(id)?, b"")
    }

    pub(super) fn told_to_end(&self, id: &str) {
        gone(self.mark(id));
    }

    /// The sealed bytes that came, as many as there are.
    pub(super) fn part(&self, receipt_id: &str) -> io::Result<PathBuf> {
        self.at("received", receipt_id, "part")
    }
}

/// Removes a file that may be gone already.
pub(super) fn gone(path: io::Result<PathBuf>) {
    if let Ok(path) = path
        && let Err(why) = fs::remove_file(&path)
        && why.kind() != io::ErrorKind::NotFound
    {
        eprintln!("share links: {} was not removed: {why}", path.display());
    }
}
