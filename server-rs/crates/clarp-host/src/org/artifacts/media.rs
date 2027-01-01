//! The files of an organization's artifacts, as this computer fetches and keeps them.
//!
//! Each lies in the organization's folder under the name it has there, whole and checked, or not
//! at all. Beside them stands which artifact shows which file. A file is given out for an artifact
//! that shows it and for no other, and is gone with the last one that does: when this member may
//! not read an artifact any more, nothing of it stays here. One that was sent into a room is given
//! only to whoever has a part in that room ([`Rooms`]), whichever artifact shows it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use clarp_org::Said;
use clarp_org::said::File as Named;
use serde::{Deserialize, Serialize};

use super::access::Rooms;
use super::held;
use crate::org::Orgs;
use crate::org::members::write_private;
use crate::org::server::{About, Fetched, OrgRefusal, Server};

/// The folder of the files in the organization's own.
pub(super) const FOLDER: &str = "media";
const INDEX: &str = "index.json";
/// So many files are asked about at the same time.
const ASKED_AT_ONCE: usize = 8;
/// The longest text that is read out of a file to be shown as one.
const TEXT_MOST: u64 = 16 * 1024 * 1024;

/// What is known of a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// The artifacts that show it, or showed it once.
    artifacts: BTreeSet<String>,
    /// What its server says of it, where it was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told: Option<About>,
    /// How it came here. Not set: it was not fetched yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fetched: Option<Came>,
}

impl Entry {
    fn about(&self) -> Option<&About> {
        let came = self.fetched.as_ref().map(|came| &came.about);
        came.or(self.told.as_ref())
    }
}

/// A file as it came.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Came {
    pub sha256: String,
    #[serde(flatten)]
    pub about: About,
}

type Index = BTreeMap<String, Entry>;

/// The files of one organization on this computer.
#[derive(Clone)]
pub(super) struct Files {
    dir: PathBuf,
    /// One change of the index at a time.
    one: Arc<Mutex<()>>,
}

fn not_kept(why: impl std::fmt::Display) -> OrgRefusal {
    OrgRefusal::new(
        503,
        "not_kept",
        format!("The file could not be kept: {why}"),
    )
}

/// The names of the files a text at the organization shows.
pub(super) fn named(said: &Said) -> impl Iterator<Item = String> {
    said.files().into_iter().filter_map(|file| match file {
        Named::There(media_id) => Some(media_id),
        Named::Here(_) | Named::Through { .. } => None,
    })
}

impl Files {
    pub(super) fn of(orgs: &Orgs, org_id: &str) -> Result<Self, OrgRefusal> {
        let folder = orgs
            .folder(org_id)
            .ok_or_else(|| not_kept("this Host keeps no data"))?;
        Ok(Self {
            dir: folder.join(FOLDER),
            one: orgs.desk().files.clone(),
        })
    }

    fn index(&self) -> (MutexGuard<'_, ()>, Index) {
        let one = held(&self.one);
        // What cannot be read is not known: a file is fetched again, and one that no artifact is
        // known to show is given to nobody.
        let index = fs::read(self.dir.join(INDEX)).ok();
        let index = index.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        (one, index.unwrap_or_default())
    }

    fn write(&self, index: &Index) -> Result<(), OrgRefusal> {
        crate::crash_hook::ensure_private_dir(&self.dir).map_err(not_kept)?;
        let bytes = serde_json::to_vec(index).map_err(not_kept)?;
        write_private(&self.dir.join(INDEX), &bytes).map_err(not_kept)
    }

    /// Writes down that an artifact shows these files.
    pub(super) fn shown_by(
        &self,
        artifact_id: &str,
        files: impl IntoIterator<Item = String>,
    ) -> Result<(), OrgRefusal> {
        let (_one, mut index) = self.index();
        let mut news = false;
        for media_id in files {
            if valid(&media_id) {
                let entry = index.entry(media_id).or_default();
                news |= entry.artifacts.insert(artifact_id.to_owned());
            }
        }
        if news { self.write(&index) } else { Ok(()) }
    }

    /// The artifacts that files are known of here.
    pub(super) fn artifacts(&self) -> BTreeSet<String> {
        let (_one, index) = self.index();
        index
            .into_values()
            .flat_map(|entry| entry.artifacts)
            .collect()
    }

    /// Whether this artifact shows this file, as far as is known here.
    pub(super) fn is_shown_by(&self, artifact_id: &str, media_id: &str) -> bool {
        let (_one, index) = self.index();
        index
            .get(media_id)
            .is_some_and(|entry| entry.artifacts.contains(artifact_id))
    }

    /// What is known of these files. Where nothing is yet, the `server` is asked, if there is one
    /// to ask; a file it does not tell of is not in the answer.
    pub(super) fn about(&self, server: Option<&Server>, ids: &[String]) -> BTreeMap<String, About> {
        let mut known: BTreeMap<String, About> = {
            let (_one, index) = self.index();
            let about = |id: &String| Some((id.clone(), index.get(id)?.about()?.clone()));
            ids.iter().filter_map(about).collect()
        };
        let unknown: Vec<&String> = ids
            .iter()
            .filter(|id| valid(id) && !known.contains_key(*id))
            .collect();
        let Some(server) = server.filter(|_| !unknown.is_empty()) else {
            return known;
        };
        let mut news = BTreeMap::new();
        for some in unknown.chunks(ASKED_AT_ONCE) {
            std::thread::scope(|all| {
                let mut asked = Vec::new();
                for &id in some {
                    asked.push((id, all.spawn(move || server.about(id))));
                }
                for (id, asked) in asked {
                    if let Ok(Ok(about)) = asked.join() {
                        news.insert(id.clone(), about);
                    }
                }
            });
        }
        let (_one, mut index) = self.index();
        for (id, about) in &news {
            if let Some(entry) = index.get_mut(id) {
                entry.told = Some(about.clone());
            }
        }
        // Where it cannot be written down it is asked again.
        let _ = self.write(&index);
        known.extend(news);
        known
    }

    /// A file that an artifact is known to show, fetched where it is not here yet, for somebody who
    /// may have what was sent into these `rooms`.
    pub(super) fn get(
        &self,
        server: &Server,
        media_id: &str,
        rooms: &Rooms,
    ) -> Result<(PathBuf, Came), OrgRefusal> {
        if !valid(media_id) {
            return Err(no_such_file());
        }
        // What is here was fetched for somebody who belongs there.
        server.lets_in()?;
        let path = self.dir.join(media_id);
        let known = {
            let (_one, mut index) = self.index();
            index.remove(media_id).unwrap_or_default()
        };
        let is_theirs = |about: &About| rooms.open(about.room.as_deref());
        if known.about().is_some_and(|about| !is_theirs(about)) {
            return Err(no_such_file());
        }
        let bytes = |came: &Came| came.about.bytes;
        let whole = |came: &Came| fs::metadata(&path).is_ok_and(|file| file.len() == bytes(came));
        if let Some(came) = known.fetched.filter(whole) {
            return Ok((path, came));
        }
        crate::crash_hook::ensure_private_dir(&self.dir).map_err(not_kept)?;
        let part = Part::new(&self.dir).map_err(not_kept)?;
        let Fetched { sha256, about } = server.download(media_id, &mut part.file()?)?;
        let came = Came { sha256, about };
        let (_one, mut index) = self.index();
        // The last artifact that showed it may have been closed to this member while it came.
        let Some(entry) = index
            .get_mut(media_id)
            .filter(|entry| !entry.artifacts.is_empty())
        else {
            return Err(no_such_file());
        };
        fs::rename(&part.path, &path).map_err(not_kept)?;
        entry.fetched = Some(came.clone());
        self.write(&index)?;
        match is_theirs(&came.about) {
            true => Ok((path, came)),
            false => Err(no_such_file()),
        }
    }

    /// The text a file holds, for an artifact whose text lies in one.
    pub(super) fn text(
        &self,
        server: &Server,
        media_id: &str,
        rooms: &Rooms,
    ) -> Result<String, OrgRefusal> {
        let (path, came) = self.get(server, media_id, rooms)?;
        if came.about.bytes > TEXT_MOST {
            let why = "This text is too long to be shown.";
            return Err(OrgRefusal::new(413, "content_too_long", why));
        }
        let bytes = fs::read(path).map_err(not_kept)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Nothing of this artifact stays here. A file that another one shows stays for that one.
    pub(super) fn forget(&self, artifact_id: &str) -> Result<(), OrgRefusal> {
        let (_one, mut index) = self.index();
        let mut gone = Vec::new();
        index.retain(|media_id, entry| {
            let was = entry.artifacts.remove(artifact_id);
            let goes = was && entry.artifacts.is_empty();
            if goes {
                gone.push(media_id.clone());
            }
            !goes
        });
        for media_id in gone {
            match fs::remove_file(self.dir.join(media_id)) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(not_kept(why)),
                _ => {}
            }
        }
        if self.dir.join(INDEX).exists() {
            self.write(&index)
        } else {
            Ok(())
        }
    }

    /// What a Host that was stopped left here: files that were on their way, and those of artifacts
    /// that were closed to this member just then.
    pub(super) fn sweep(&self) {
        let (_one, index) = self.index();
        let entries = fs::read_dir(&self.dir).into_iter().flatten();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name != INDEX && !index.contains_key(&*name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Whether this is a name a file can have there and in a folder here.
pub(super) fn valid(media_id: &str) -> bool {
    clarp_org::artifact_id(media_id).as_deref() == Some(media_id)
}

pub(super) fn no_such_file() -> OrgRefusal {
    let why = "This artifact shows no such file.";
    OrgRefusal::new(404, "media_not_found", why)
}

/// A file while it comes. Unless it gets its name it is gone again.
struct Part {
    path: PathBuf,
}

impl Part {
    fn new(dir: &Path) -> io::Result<Self> {
        let path = dir.join(format!(".{}.part", crate::ids::hex(8)));
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self { path })
    }

    fn file(&self) -> Result<File, OrgRefusal> {
        OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(not_kept)
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
