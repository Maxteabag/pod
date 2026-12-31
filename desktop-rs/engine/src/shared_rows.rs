//! Artifacts an organization keeps, under names only this window knows. Each
//! has a row here like those of a Host, so that the same cards, lists and
//! viewers show it. No Host has them: whatever looks for the Host of such a
//! name finds none, and asks nobody ([`only_here`]). Its files come from the
//! organization, through the reader that is kept with the row.
//!
//! What one's own artifact was before is shown in the same way: under a name
//! of the window's, with the files it had on the computer that keeps it.

use std::collections::HashMap;

use clarp_core::artifact_summary::{complete, sha256_hex};
use clarp_core::chat_key::names_shared;
use clarp_core::org_client::OrgKey;
use clarp_net::{KeptFiles, MediaReadError};
use serde_json::{Value, json};

use crate::{Change, Engine, Hydration, MediaPairing, Message, StatusTone, TranscriptImageReply, TranscriptImageRequest};

pub(crate) use clarp_core::chat_key::only_here;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptBy {
    Organization(OrgKey),
    /// One of the person's own, by its address.
    Computer(String),
}

/// Who keeps an artifact that has its name only here, and how its files are
/// read.
#[derive(Clone)]
pub struct Keeper {
    pub by: KeptBy,
    /// Names the artifact for good. The name in this window is another one
    /// each time the app runs.
    pub scope: String,
    /// None while nobody is signed in there.
    pub files: Option<KeptFiles>,
}

impl Keeper {
    /// None for what is one's own.
    pub fn org(&self) -> Option<&OrgKey> {
        match &self.by {
            KeptBy::Organization(org) => Some(org),
            KeptBy::Computer(_) => None,
        }
    }

    /// Where it is kept.
    pub fn origin(&self) -> &str {
        match &self.by {
            KeptBy::Organization(org) => &org.origin,
            KeptBy::Computer(address) => address,
        }
    }

    /// Its files can be read there, as far as this computer knows.
    fn reads(&self) -> Option<&KeptFiles> {
        self.files.as_ref().filter(|files| files.generation() == 0)
    }
}

impl PartialEq for Keeper {
    fn eq(&self, other: &Self) -> bool {
        let owner = |keeper: &Self| keeper.files.as_ref().map(KeptFiles::owner);
        let same_files = match (owner(self), owner(other)) {
            (Some(one), Some(two)) => one.ptr_eq(&two),
            (one, two) => one.is_none() && two.is_none(),
        };
        self.by == other.by && self.scope == other.scope && same_files
    }
}

#[derive(Default)]
pub(crate) struct SharedRows {
    rows: HashMap<String, Shared>,
    /// Files that were asked for, by the tag of the request.
    reads: HashMap<String, Read>,
}

struct Shared {
    keeper: Keeper,
    row: Value,
    /// Why what a list left out of the row could not be read.
    problem: Option<String>,
    /// How the last thing that was done with it went.
    status: (String, StatusTone),
}

enum Read {
    Coming { _request: Request },
    Here(Result<Vec<u8>, String>),
}

/// It ends when nobody waits for its answer any more.
struct Request(tokio::task::AbortHandle);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Shared {
    fn pairing(&self) -> Option<MediaPairing> {
        self.keeper.reads().map(MediaPairing::of_shared)
    }
}

impl Engine {
    /// Shows `row` under `name`, in place of what was there. `problem` says
    /// why what a list left out of it could not be read.
    pub fn show_shared(&mut self, name: &str, keeper: &Keeper, row: Value, problem: Option<String>) {
        if !names_shared(name) {
            return;
        }
        // One reader is behind all of its versions.
        for shared in self.shared.rows.values_mut().filter(|shared| shared.keeper.scope == keeper.scope && shared.keeper != *keeper) {
            shared.keeper = keeper.clone();
            self.changes.push(Change::Updates);
        }
        let held = self.shared.rows.get(name);
        if held.is_some_and(|held| held.keeper == *keeper && held.row == row && held.problem == problem) {
            return;
        }
        let status = held.map(|held| held.status.clone()).unwrap_or_default();
        self.shared.rows.insert(name.to_owned(), Shared { keeper: keeper.clone(), row, problem, status });
        self.changes.push(Change::Updates);
    }

    /// Whoever reads or plays an artifact keeps the version they opened:
    /// `version` stands for what is under `name` now, and stays that. False
    /// when there is nothing, or not all of it.
    pub fn pin_shared(&mut self, name: &str, version: &str) -> bool {
        let whole = |shared: &&Shared| names_shared(version) && complete(&shared.row);
        let Some(shared) = self.shared.rows.get(name).filter(whole) else { return false };
        let (keeper, mut row) = (shared.keeper.clone(), shared.row.clone());
        row["artifact_id"] = version.into();
        row["session"] = version.into();
        self.show_shared(version, &keeper, row, None);
        true
    }

    /// Shows what artifact `id` of one's own was before, as `row` says it,
    /// under `name`. Its files come from the computer that has the artifact.
    /// False when none has it.
    pub fn show_earlier(&mut self, name: &str, id: &str, row: Value) -> bool {
        let Some((_, owner)) = self.artifact_with_owner(id).filter(|_| names_shared(name)) else { return false };
        let scope = sha256_hex(&json!(["earlier", owner.native_scope(), id]).to_string());
        let known = self.shared.rows.values().map(|shared| &shared.keeper).find(|keeper| keeper.scope == scope && keeper.reads().is_some());
        let keeper = known.cloned().unwrap_or_else(|| Keeper {
            by: KeptBy::Computer(owner.base_url().to_owned()),
            scope,
            files: Some(KeptFiles::of_host(&owner.api)),
        });
        self.show_shared(name, &keeper, row, None);
        true
    }

    /// The person may not read it any more, or nothing shows it.
    pub fn forget_shared(&mut self, name: &str) {
        if self.shared.rows.remove(name).is_some() {
            self.changes.push(Change::Updates);
        }
    }

    /// The organization was left.
    pub fn forget_shared_of(&mut self, keeper: &OrgKey) {
        let before = self.shared.rows.len();
        self.shared.rows.retain(|_, shared| shared.keeper.org() != Some(keeper));
        if self.shared.rows.len() != before {
            self.changes.push(Change::Updates);
        }
    }

    /// Every name that something is shown under.
    pub fn shared_names(&self) -> impl Iterator<Item = &str> {
        self.shared.rows.keys().map(String::as_str)
    }

    /// Who keeps the artifact that is shown under `name`. None for a Host's.
    pub fn shared_keeper(&self, name: &str) -> Option<&Keeper> {
        self.shared.rows.get(name).map(|shared| &shared.keeper)
    }

    pub(crate) fn shared_row(&self, name: &str) -> Option<&Value> {
        self.shared.rows.get(name).map(|shared| &shared.row)
    }

    /// The organization's own part of the app reads what is missing.
    pub(crate) fn shared_hydration(&self, name: &str) -> Hydration {
        match self.shared.rows.get(name) {
            None => Hydration::Unknown,
            Some(shared) if complete(&shared.row) => Hydration::Ready,
            Some(shared) => shared.problem.clone().map_or(Hydration::Loading, Hydration::Failed),
        }
    }

    pub(crate) fn shared_status(&self, name: &str) -> (&str, StatusTone) {
        self.shared.rows.get(name).map_or(("", StatusTone::Plain), |shared| (&shared.status.0, shared.status.1))
    }

    pub(crate) fn set_shared_status(&mut self, name: &str, status: &str, tone: StatusTone) {
        if let Some(shared) = self.shared.rows.get_mut(name) {
            shared.status = (status.to_owned(), tone);
            self.changes.push(Change::Updates);
        }
    }

    // ---- its files

    /// Ends when somebody else reads the artifact, or nobody may.
    pub(crate) fn shared_pairing(&self, name: &str) -> Option<MediaPairing> {
        self.shared.rows.get(name)?.pairing()
    }

    /// What names the artifact for good.
    pub(crate) fn shared_scope(&self, name: &str) -> Option<&str> {
        self.shared.rows.get(name).map(|shared| shared.keeper.scope.as_str())
    }

    /// Reads one of its files. The answer waits under the tag of the request.
    pub(crate) fn read_shared(&mut self, name: &str, path: &str, tag: String) -> Option<TranscriptImageRequest> {
        let shared = self.shared.rows.get(name)?;
        let (pairing, files) = (shared.pairing()?, shared.keeper.files.clone()?);
        // What follows is for whoever asks, to tell one request from another.
        let path = path.split('#').next().unwrap_or_default().to_owned();
        let (sender, wake, tagged) = (self.sender.clone(), self.wake.clone(), tag.clone());
        let read = self.runtime.spawn(async move {
            let file = files.whole(&path).await.map_err(MediaReadError::message);
            if sender.send(Message::SharedFile { tag: tagged, file }).is_ok() {
                wake();
            }
        });
        self.shared.reads.insert(tag.clone(), Read::Coming { _request: Request(read.abort_handle()) });
        Some(TranscriptImageRequest::new(name, pairing, tag))
    }

    pub(crate) fn shared_file(&mut self, tag: &str, file: Result<Vec<u8>, String>) {
        if let Some(read) = self.shared.reads.get_mut(tag) {
            *read = Read::Here(file);
            self.changes.push(crate::updates::image_change(tag));
        }
    }

    pub(crate) fn take_shared(&mut self, tag: &str) -> TranscriptImageReply {
        match self.shared.reads.remove(tag) {
            None => TranscriptImageReply::Abandoned,
            Some(Read::Here(file)) => TranscriptImageReply::Received(file),
            Some(coming) => {
                self.shared.reads.insert(tag.to_owned(), coming);
                TranscriptImageReply::Pending
            }
        }
    }

    pub(crate) fn abandon_shared(&mut self, tag: &str) {
        self.shared.reads.remove(tag);
    }

    /// A player's name for exactly this recording, whatever this window
    /// calls the artifact.
    pub(crate) fn shared_card_key(&self, row: &Value) -> Option<String> {
        let name = row["artifact_id"].as_str()?;
        self.shared_pairing(name)?;
        if !crate::publications::playable_card(row) {
            return None;
        }
        let number = if row["history_revision"].is_null() { &row["revision"] } else { &row["history_revision"] };
        let made = serde_json::to_string(&(self.shared_scope(name)?, number, &row["type"], &row["url"])).ok()?;
        Some(format!("card:{}", sha256_hex(&made)))
    }
}
