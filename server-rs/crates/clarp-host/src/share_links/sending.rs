//! Bringing one artifact to the server, step by step, from wherever it stopped.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::Arc;

use clarp_ports::blobs::Blobs;
use clarp_share::bare::{Bare, Part};
use clarp_share::{Link, Manifest, Token, Unsealed};
use serde::{Deserialize, Serialize};

use super::bare::Blob;
use super::kept::{Free, Place, Sent, SentState, WhileRoom, disk, gone, room};
use super::relay::{No, Relay, over};

/// What is kept of an artifact until it is sealed: what it says, and under which names its files
/// lie here. The bytes under such a name never change.
#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub manifest: Manifest,
    pub blobs: Vec<String>,
    /// How each goes out, where it is not sent as it lies here.
    #[serde(default)]
    pub parts: Vec<Option<Vec<Part>>>,
}

/// The user ended it while it was on its way.
const ENDING: &str = "ending";

/// What is left to do for a link.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Left {
    Nothing,
    /// The same again after a while.
    Later,
}

pub(super) struct Sender<'a> {
    pub place: &'a Place,
    pub relay: &'a Relay,
    pub blobs: &'a Arc<dyn Blobs>,
    pub free: Free<'a>,
}

/// The state the server's word for it is here.
fn state_of(said: &str) -> SentState {
    match said {
        "sending" => SentState::Sending,
        "taken" => SentState::Taken,
        "expired" => SentState::Expired,
        "ended" => SentState::Ended,
        _ => SentState::Open,
    }
}

impl Sender<'_> {
    fn forget_content(&self, id: &str) {
        gone(self.place.sealed(id));
        gone(self.place.snapshot(id));
    }

    fn failed(&self, row: &mut Sent, why: &str) -> io::Result<Left> {
        row.state = SentState::Failed;
        why.clone_into(&mut row.why);
        // What lies there, lies there for nothing.
        self.place.to_end(&row.id)?;
        self.place.keep_sent(row)?;
        self.forget_content(&row.id);
        Ok(Left::Later)
    }

    /// Goes on with this link until it is done or has to wait. `row` is as it is kept.
    pub(super) fn go_on(&self, row: &mut Sent, now: i64) -> io::Result<Left> {
        let Some(owner) = Token::kept(&row.owner) else {
            return Ok(Left::Nothing);
        };
        if self.place.is_ending(&row.id) {
            return self.end(row, &owner);
        }
        if row.state != SentState::Sending {
            return Ok(Left::Nothing);
        }
        if row.expires_at <= now {
            row.state = SentState::Expired;
            self.place.keep_sent(row)?;
            self.forget_content(&row.id);
            return Ok(Left::Nothing);
        }
        let origin = row.url.split_once("/s/").map_or("", |(origin, _)| origin);
        let Ok(link) = Link::read(&row.url, &[origin]) else {
            return self.failed(row, "not_kept");
        };
        if let Err(why) = self.sealed(row, &link) {
            return match why {
                Unsealed::Changed(_) | Unsealed::Manifest | Unsealed::Crypto => {
                    self.failed(row, "file_gone")
                }
                // A full disk may have room later; the snapshot stays.
                Unsealed::Io(why) => {
                    disk(&why).clone_into(&mut row.why);
                    self.place.keep_sent(row)?;
                    Ok(Left::Later)
                }
            };
        }
        match self.upload(row, &owner, &link) {
            Ok(state) => {
                row.state = state;
                row.why.clear();
                self.place.keep_sent(row)?;
                self.forget_content(&row.id);
                Ok(Left::Nothing)
            }
            Err(No::Later(_)) => Ok(Left::Later),
            Err(No::Refused(code)) => match code.as_str() {
                ENDING => self.end(row, &owner),
                "expired" | "ended" => {
                    row.state = state_of(&code);
                    self.place.keep_sent(row)?;
                    self.forget_content(&row.id);
                    Ok(Left::Nothing)
                }
                // It is asked again: there may be room, and the parts that are there stay.
                "share_storage_full" | "too_many_links" | "upload_restarted" | "parts_missing" => {
                    Ok(Left::Later)
                }
                _ => self.failed(row, &code),
            },
        }
    }

    fn end(&self, row: &mut Sent, owner: &Token) -> io::Result<Left> {
        match self.relay.end(&row.id, owner) {
            Ok(()) => {}
            // It was never made there, or is over already.
            Err(No::Refused(code)) if over(&code) => {}
            // Until the server has said so, it can still be opened.
            Err(_) => return Ok(Left::Later),
        }
        if row.state != SentState::Failed {
            row.state = SentState::Ended;
        }
        self.place.keep_sent(row)?;
        self.place.told_to_end(&row.id);
        self.forget_content(&row.id);
        Ok(Left::Nothing)
    }

    /// Seals the snapshot, where that is not done yet.
    fn sealed(&self, row: &Sent, link: &Link) -> Result<(), Unsealed> {
        let sealed = self.place.sealed(&row.id)?;
        if fs::metadata(&sealed).is_ok_and(|file| file.len() == row.bytes) {
            return Ok(());
        }
        let kept = BufReader::new(File::open(self.place.snapshot(&row.id)?)?);
        let snapshot: Snapshot = serde_json::from_reader(kept).map_err(io::Error::from)?;
        if !room(self.free, row.bytes) {
            return Err(io::Error::from(io::ErrorKind::StorageFull).into());
        }
        let next = sealed.with_extension("sealing");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&next)?;
        let blob = |at: usize| {
            let name = snapshot.blobs.get(at).ok_or(io::ErrorKind::NotFound)?;
            let of = Blob {
                blobs: self.blobs.clone(),
                name: name.clone(),
            };
            let whole = || {
                let len = snapshot.manifest.files.get(at).map_or(0, |file| file.bytes);
                vec![Part::Kept { from: 0, len }]
            };
            let parts = snapshot.parts.get(at).cloned().flatten();
            Ok(Bare::new(of, parts.unwrap_or_else(whole)))
        };
        let mut out = BufWriter::new(WhileRoom::new(&file, self.free));
        let done = clarp_share::seal(&link.secrets(), &snapshot.manifest, blob, &mut out);
        drop(out);
        let done = done.and_then(|()| {
            file.sync_all()?;
            Ok(fs::rename(&next, &sealed)?)
        });
        if done.is_err() {
            gone(Ok(next));
        }
        done
    }

    fn upload(&self, row: &Sent, owner: &Token, link: &Link) -> Result<SentState, No> {
        let broken = |why: &dyn std::fmt::Display| No::Later(why.to_string());
        let claim = link.secrets().claim().map_err(|why| broken(&why))?;
        let path = self.place.sealed(&row.id).map_err(|why| broken(&why))?;
        let mut sealed = File::open(path).map_err(|why| broken(&why))?;
        let create = || {
            self.relay.create(
                &row.id,
                owner,
                &claim,
                row.bytes,
                row.expires_at,
                row.one_person,
            )
        };
        let upload = create()?;
        if upload.state != "sending" {
            return Ok(state_of(&upload.state));
        }
        for number in 1..=upload.part_count {
            if self.place.is_ending(&row.id) {
                return Err(No::Refused(ENDING.to_owned()));
            }
            if !upload.parts.contains(&number) {
                self.relay.part(
                    &row.id,
                    owner,
                    number,
                    upload.part_bytes,
                    &mut sealed,
                    row.bytes,
                )?;
            }
        }
        self.relay.ready(&row.id, owner)?;
        Ok(SentState::Open)
    }

    /// Asks the server how a link stands that is not over.
    pub(super) fn look(&self, row: &Sent) -> Result<(), No> {
        let Some(owner) = Token::kept(&row.owner) else {
            return Ok(());
        };
        let now = self.relay.standing(&row.id, &owner)?;
        let kept = self.place.stands(&row.id, |row| {
            row.state = state_of(&now.state);
            row.taken = now.taken;
            row.received = now.received;
        });
        kept.map_err(|why| No::Later(why.to_string()))
    }
}
