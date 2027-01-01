//! Bringing what a link leads to here, step by step, from wherever it stopped.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::Arc;

use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::{FromOutside, New, for_others, kinds};
use clarp_kernel::media::{self, Asset, MAX_BYTES};
use clarp_org::Said;
use clarp_org::said::Named;
use clarp_ports::blobs::Blobs;
use clarp_ports::kv::StoreError;
use clarp_share::{Link, Manifest, Opened, Token, Unopened};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::kept::{
    DISK_FULL, Free, Place, Received, ReceivedState, Stored, Until, WhileRoom, disk, gone, room,
};
use super::making::name;
use super::relay::{No, Relay, Taken, over};
use crate::library::libraries::RECEIVED;
use crate::library::sides;

/// The link is not whole, or what came is not what was sent.
pub(super) const DAMAGED: &str = "damaged";
/// A newer Pod made it.
pub(super) const NEWER: &str = "newer";
/// It is so much that the user is asked whether they want it anyway.
pub(super) const VERY_LARGE: &str = "very_large";
/// What stands in the place of a file that did not come along. It leads nowhere.
pub(super) const NOT_HERE: &str = "theirs-not-here";

/// What an app is shown that opens somebody else's page as if it were one of an agent's.
const NOTE: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
    <body style=\"font:17px system-ui;padding:24px\"><p>Update Pod to open this.</p>\
    <p>Somebody sent you this page. This version of Pod cannot open it safely.</p></body></html>";

pub(super) enum Next {
    /// It is all here: what is to be filed.
    File(Box<Arrival>),
    /// The same again after a while.
    Later,
    Over,
}

/// An artifact that came, as it is to be made here, and its files, whose bytes are kept already.
pub(super) struct Arrival {
    pub new: New,
    pub assets: Vec<Asset>,
}

pub(super) struct Receiver<'a> {
    pub place: &'a Place,
    pub relay: &'a Relay,
    pub blobs: &'a Arc<dyn Blobs>,
    /// It is asked again and again while something is written.
    pub free: Free<'a>,
    /// Whether the library would take it, asked before anything of it is kept there.
    pub takes: Takes<'a>,
    /// Whether its artifact is in the library. An error where that cannot be told now.
    pub in_library: &'a dyn Fn(&Received) -> io::Result<bool>,
    /// Takes these files out of the store, except what something else has as well.
    pub take_back: &'a dyn Fn(&[Stored]) -> io::Result<()>,
}

/// Why the library would not take this artifact with these files.
pub(super) type Takes<'a> = &'a dyn Fn(&New, &[Asset]) -> Result<(), String>;

/// Why what came is not filed.
enum Unfit {
    Damaged,
    Newer,
    /// It is not read before the user wants it.
    Large,
    /// The user does not want it any more.
    Stopped,
    Io(io::Error),
}

impl From<Unopened> for Unfit {
    fn from(why: Unopened) -> Self {
        match why {
            Unopened::Damaged => Self::Damaged,
            Unopened::Newer => Self::Newer,
            Unopened::Io(why) => Self::Io(why),
        }
    }
}

impl From<io::Error> for Unfit {
    fn from(why: io::Error) -> Self {
        Self::Io(why)
    }
}

/// What is still to be written: what has not come yet, and all of it again in the library.
fn to_write(bytes: u64, here: u64) -> u64 {
    bytes.saturating_sub(here).saturating_add(bytes)
}

pub(super) fn new_artifact_id() -> String {
    format!("artifact_{}", crate::ids::hex(16))
}

/// The id a file gets here: the same each time this artifact is filed, and another one where it was
/// thrown away here and is asked for anew.
fn asset_id(row: &Received, at: usize) -> String {
    let digest = Sha256::digest(format!("{}/{at}", row.artifact_id));
    format!("asset_{}", &format!("{digest:x}")[..32])
}

impl Receiver<'_> {
    pub(super) fn failed(&self, row: &mut Received, why: &str) -> io::Result<Next> {
        if self.is_filed(row)? {
            return Ok(Next::Later);
        }
        row.state = ReceivedState::Failed;
        why.clone_into(&mut row.why);
        self.place.keep_going(row)?;
        gone(self.place.part(&row.receipt_id));
        Ok(Next::Over)
    }

    /// Takes back what is in the store for it. Where its artifact is in the library already, the
    /// Host stopped before that was written down, and it is written down now.
    fn is_filed(&self, row: &mut Received) -> io::Result<bool> {
        if (self.in_library)(row)? {
            self.filed(row)?;
            return Ok(true);
        }
        if !row.stored.is_empty() {
            // What was taken back is never taken in again under the same id. So whoever opens the
            // link again in the middle of this gets it under another one.
            self.place.rename(row, new_artifact_id())?;
            (self.take_back)(&row.stored)?;
            row.stored.clear();
        }
        Ok(false)
    }

    /// Lays down what the user does not want any more, and keeps nothing of it. What is in the
    /// library already stays: it came before they said so.
    fn stopped(&self, row: &mut Received) -> io::Result<Next> {
        let over = matches!(row.state, ReceivedState::Done | ReceivedState::Failed);
        let filed = row.state == ReceivedState::Filed || (!over && self.is_filed(row)?);
        if !filed && !over {
            gone(self.place.part(&row.receipt_id));
            row.here = 0;
            row.state = ReceivedState::Stopped;
            row.why.clear();
            self.place.keep_going(row)?;
        }
        self.place.no_longer_to_stop(&row.receipt_id);
        Ok(if filed { Next::Later } else { Next::Over })
    }

    fn room(&self, needed: u64) -> bool {
        room(self.free, needed)
    }

    /// Waits until there is room, and gives back what was taken of it. It begins anew then.
    fn full(&self, row: &mut Received) -> io::Result<Next> {
        gone(self.place.part(&row.receipt_id));
        row.here = 0;
        DISK_FULL.clone_into(&mut row.why);
        self.place.keep_going(row)?;
        Ok(Next::Later)
    }

    /// The disk did not take it, or did not give it back.
    fn not_kept(&self, row: &mut Received, why: &io::Error) -> io::Result<Next> {
        match disk(why) {
            DISK_FULL => self.full(row),
            why => self.later(row, why),
        }
    }

    /// Waits for something that may pass, and says what.
    fn later(&self, row: &mut Received, why: &str) -> io::Result<Next> {
        if row.why != why {
            why.clone_into(&mut row.why);
            self.place.keep_going(row)?;
        }
        Ok(Next::Later)
    }

    fn no(&self, row: &mut Received, no: &No) -> io::Result<Next> {
        match no {
            No::Later(_) => self.later(row, "unreachable"),
            No::Refused(code) if over(code) || code == "taken" || code == "received" => {
                self.failed(row, code)
            }
            No::Refused(code) if code == DISK_FULL => self.full(row),
            No::Refused(code) => self.later(row, code),
        }
    }

    /// Goes on with this receipt until it is all here, over, or has to wait. `tell` is called
    /// whenever more of it is here.
    pub(super) fn go_on(
        &self,
        row: &mut Received,
        now: i64,
        tell: &dyn Fn(&Received),
    ) -> io::Result<Next> {
        if self.place.is_stopping(&row.receipt_id) {
            return self.stopped(row);
        }
        // One that is done has neither its link nor its token left, and may still be looked at again.
        if row.state.rests() {
            return Ok(Next::Over);
        }
        let origin = row.url.split_once("/s/").map_or("", |(origin, _)| origin);
        let (Ok(link), Some(taker)) = (Link::read(&row.url, &[origin]), Token::kept(&row.taker))
        else {
            return self.failed(row, DAMAGED);
        };
        if row.state == ReceivedState::Filed {
            return self.say_received(row, &taker);
        }
        // One that waited for the user's yes is all here, also where the link is over by now.
        let here = fs::metadata(self.place.part(&row.receipt_id)?);
        let waited = row.agreed && here.is_ok_and(|part| part.len() == row.bytes);
        if !waited && let Some(next) = self.fetched(row, &link, &taker, tell)? {
            return Ok(next);
        }
        match self.opened(row, &link, now) {
            Ok(arrival) => Ok(Next::File(Box::new(arrival))),
            Err(Unfit::Damaged) => self.failed(row, DAMAGED),
            Err(Unfit::Newer) => self.failed(row, NEWER),
            Err(Unfit::Large) => {
                row.state = ReceivedState::Asks;
                VERY_LARGE.clone_into(&mut row.why);
                self.place.keep_going(row)?;
                Ok(Next::Over)
            }
            Err(Unfit::Stopped) => self.stopped(row),
            Err(Unfit::Io(why)) => self.not_kept(row, &why),
        }
    }

    /// Downloads what is not here yet. Answers what is next where not all of it came.
    fn fetched(
        &self,
        row: &mut Received,
        link: &Link,
        taker: &Token,
        tell: &dyn Fn(&Received),
    ) -> io::Result<Option<Next>> {
        let Ok(claim) = link.secrets().claim() else {
            return self.later(row, "unreachable").map(Some);
        };
        // Asked again with the same token it answers the same, so this is also how a download that
        // broke goes on.
        let taken = match self.relay.take(&row.id, &claim, taker) {
            Ok(taken) if taken.bytes > 0 && taken.range_bytes > 0 => taken,
            Ok(_) => return self.failed(row, DAMAGED).map(Some),
            Err(no) => return self.no(row, &no).map(Some),
        };
        row.bytes = taken.bytes;
        let here = self.place.part(&row.receipt_id)?.metadata();
        let here = here.map_or(0, |part| part.len());
        if !self.room(to_write(taken.bytes, here)) {
            return self.full(row).map(Some);
        }
        row.state = ReceivedState::Downloading;
        row.why.clear();
        self.place.keep_going(row)?;
        tell(row);
        let downloaded = self.download(row, taker, &taken, tell);
        if self.place.is_stopping(&row.receipt_id) {
            return self.stopped(row).map(Some);
        }
        match downloaded {
            Ok(()) => Ok(None),
            Err(Ok(no)) => self.no(row, &no).map(Some),
            Err(Err(why)) => self.not_kept(row, &why).map(Some),
        }
    }

    fn download(
        &self,
        row: &mut Received,
        taker: &Token,
        taken: &Taken,
        tell: &dyn Fn(&Received),
    ) -> Result<(), Result<No, io::Error>> {
        let path = self.place.part(&row.receipt_id).map_err(Err)?;
        let mut part = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)
            .map_err(Err)?;
        let mut here = part.metadata().map_err(Err)?.len();
        if here > taken.bytes {
            part.set_len(0).map_err(Err)?;
            here = 0;
        }
        row.here = here;
        let stops = || self.place.is_stopping(&row.receipt_id);
        while row.here < taken.bytes {
            if stops() {
                return Err(Err(io::Error::other("stopped")));
            }
            if !self.room(to_write(taken.bytes, row.here)) {
                return Err(Err(io::ErrorKind::StorageFull.into()));
            }
            let came = self
                .relay
                .content(
                    &row.id,
                    taker,
                    row.here,
                    taken,
                    &mut Until {
                        to: WhileRoom::new(&mut part, self.free),
                        stops: &stops,
                    },
                )
                .map_err(Ok)?;
            row.here += came;
            tell(row);
        }
        part.sync_all().map_err(Err)
    }

    /// Opens what came. All of it is proved whole before anything of it is kept.
    fn opened(&self, row: &mut Received, link: &Link, now: i64) -> Result<Arrival, Unfit> {
        let path = self.place.part(&row.receipt_id)?;
        let (secrets, len) = (link.secrets(), row.bytes);
        let sealed = || File::open(&path).map(BufReader::new);
        if !row.agreed && clarp_share::weigh(&secrets, sealed()?, len)?.is_large() {
            return Err(Unfit::Large);
        }
        let mut all = Opened::new(&secrets, sealed()?, len)?;
        let mut manifest = all.take_manifest();
        manifest.title = manifest.title.replace(char::is_control, " ");
        manifest.version_label = name(&manifest.version_label);
        manifest.from_name = name(&manifest.from_name);
        if !kinds().any(|kind| kind == manifest.kind) || !for_others(&manifest.kind) {
            return Err(Unfit::Newer);
        }
        // No Host of today publishes a larger one.
        if manifest.files.iter().any(|f| f.bytes > MAX_BYTES as u64) {
            return Err(Unfit::Newer);
        }
        let mut assets = Vec::new();
        for (at, told) in manifest.files.iter().enumerate() {
            let mut bytes = Vec::new();
            all.next_file(&mut bytes)?;
            let Ok(read) = media::read(&bytes, &told.name, &told.content_type) else {
                return Err(Unfit::Newer);
            };
            assets.push(Asset {
                asset_id: asset_id(row, at),
                session: String::new(),
                source_name: read.name,
                sha256: told.sha256.clone(),
                extension: read.extension,
                mime_type: read.mime,
                bytes: told.bytes,
                width: read.width,
                height: read.height,
                caption: String::new(),
                created_by: String::new(),
                created_at: now,
                named_only: false,
            });
        }
        row.title.clone_from(&manifest.title);
        row.kind.clone_from(&manifest.kind);
        row.from_name.clone_from(&manifest.from_name);
        row.sent_at = manifest.sent_at;
        let files = manifest.files.clone();
        let (new, page) = made_here(row, manifest, &assets, now);
        if let Err(why) = (self.takes)(&new, &assets) {
            eprintln!("share links: what came is no artifact here: {why}");
            return Err(Unfit::Damaged);
        }
        // One after another: what one receipt takes back is never what another just relied on.
        let _one = self.place.storing();
        self.to_store(row, &assets)?;
        let mut begun = Vec::new();
        let again = || Ok(Opened::again(&secrets, sealed()?, len, files)?);
        let stored = again().and_then(|mut files| {
            for asset in &assets {
                if self.place.is_stopping(&row.receipt_id) {
                    return Err(Unfit::Stopped);
                }
                let mut bytes = Vec::new();
                files.next_file(&mut bytes)?;
                self.store(&mut begun, asset.blob(), &bytes)?;
            }
            match &page {
                Some((page, text)) => self.store(&mut begun, page.blob(), text.as_bytes()),
                None => Ok(()),
            }
        });
        if let Err(why) = stored {
            for name in begun {
                if let Err(why) = self.blobs.remove(&name) {
                    eprintln!("share links: {name} was not removed: {why}");
                }
            }
            return Err(why);
        }
        Ok(Arrival { new, assets })
    }

    /// Writes down which files are about to be in the store for it.
    fn to_store(&self, row: &mut Received, assets: &[Asset]) -> Result<(), Unfit> {
        // Taking them back was begun, and then the link was opened again.
        let is_ours = |one: &Stored| assets.iter().any(|new| new.asset_id == one.asset.asset_id);
        if !row.stored.iter().all(is_ours) {
            (self.take_back)(&row.stored)?;
            row.stored.clear();
        }
        let before = std::mem::take(&mut row.stored);
        for asset in assets {
            let here = self.blobs.len(&asset.blob());
            let here = here.map_err(|why| io::Error::other(why.to_string()))?;
            // One that it brought itself, before it had to wait, is its own still.
            let brought = |one: &Stored| one.is_new && one.asset.asset_id == asset.asset_id;
            row.stored.push(Stored {
                asset: asset.clone(),
                is_new: here.is_none() || before.iter().any(brought),
            });
        }
        if !row.stored.is_empty() {
            self.place.keep_going(row)?;
        }
        Ok(())
    }

    /// Keeps these bytes under this name, and writes down in `begun` what was not there before.
    fn store(&self, begun: &mut Vec<String>, name: String, bytes: &[u8]) -> Result<(), Unfit> {
        // The store says in words alone why it did not take it.
        let other = |why: StoreError| match self.room(0) {
            true => io::Error::other(why.to_string()),
            false => io::ErrorKind::StorageFull.into(),
        };
        if self.blobs.len(&name).map_err(other)?.is_some() {
            // One that was damaged is mended by it.
            self.blobs.put(&name, bytes).map_err(other)?;
            return Ok(());
        }
        if !self.room(bytes.len() as u64) {
            return Err(Unfit::Io(io::ErrorKind::StorageFull.into()));
        }
        self.blobs.put(&name, bytes).map_err(other)?;
        begun.push(name);
        Ok(())
    }

    /// What was brought is in the library.
    pub(super) fn filed(&self, row: &mut Received) -> io::Result<()> {
        row.state = ReceivedState::Filed;
        row.why.clear();
        row.stored.clear();
        self.place.keep_going(row)?;
        gone(self.place.part(&row.receipt_id));
        Ok(())
    }

    /// Tells the server that it is safely kept, so that one person's is deleted there at once.
    fn say_received(&self, row: &mut Received, taker: &Token) -> io::Result<Next> {
        match self.relay.received(&row.id, taker) {
            Ok(()) => {}
            Err(No::Refused(code)) if over(&code) => {}
            Err(_) => return Ok(Next::Later),
        }
        row.state = ReceivedState::Done;
        // Nothing is asked with them again.
        row.url.clear();
        row.taker.clear();
        self.place.keep_going(row)?;
        Ok(Next::Over)
    }
}

/// The artifact as it is made here: its files by the names they have here, and every other name
/// of a file by one that leads nowhere. What others wrote must not show a file of this Host.
/// Answers the page of one that is a page as well: it is kept apart.
fn made_here(
    row: &Received,
    manifest: Manifest,
    assets: &[Asset],
    now: i64,
) -> (New, Option<(Page, String)>) {
    let said = Said::new(
        &manifest.kind,
        &manifest.title,
        &manifest.summary,
        &manifest.version_label,
        manifest.payload,
        None,
    );
    let said = said.with_files(&mut |named| {
        let known = match named {
            Named::Here(id) => manifest.files.iter().position(|file| file.id == id),
            _ => None,
        };
        let asset = known.and_then(|at| assets.get(at));
        Some(asset.map_or_else(
            || format!("/media/{NOT_HERE}"),
            |asset| format!("/media/{}", asset.asset_id),
        ))
    });
    let (mut says, page) = sides::says(said);
    if page.is_some() {
        says.payload.insert("content".to_owned(), json!(NOTE));
        // Nobody here is asked anything by a form somebody else made.
        says.payload.remove("answer_schema");
        // Nor does it tell its maker that it was opened.
        says.payload.remove("connect_origins");
        says.payload.insert("read_only".to_owned(), json!(true));
    }
    let new = New {
        library_id: Some(RECEIVED.to_owned()),
        kind: says.kind,
        title: says.title,
        summary: says.summary,
        status: "ready".to_owned(),
        payload: Some(Value::Object(says.payload)),
        artifact_id: row.artifact_id.clone(),
        version_label: Some(json!(says.version_label)),
        from_outside: Some(Box::new(FromOutside {
            name: manifest.from_name,
            sent_at: manifest.sent_at,
            received_at: now,
            page: page.as_ref().map(|(page, _)| page.clone()),
        })),
        ..New::default()
    };
    (new, page)
}
