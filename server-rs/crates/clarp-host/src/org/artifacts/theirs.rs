//! The artifacts of others in an organization, as far as this computer has to do with them.
//!
//! What stands in one is read at its server whenever somebody asks for it. Kept here are the
//! revision each reader was told of last ([`super::pull`]), and what an agent wrote into one while
//! the server did not answer. That goes there by itself once it does, together with what others
//! made of it meanwhile, by the same arithmetic as everything that is shared from here. Where the
//! two do not go together, or this member may not read it any more, nothing is lost: it waits for
//! somebody to choose, or becomes an artifact of the agent's own, or of its owner's where that one
//! is gone ([`super::refused`]).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clarp_kernel::artifacts::history::{Author, REVISION_CONFLICT};
use clarp_org::link::Conflict;
use clarp_org::{Said, TakenOut, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::OwnedMutexGuard;

use super::access::{Reads, no_such_artifact};
use super::meant::Meant;
use super::media::{Files, valid};
use super::outgoing::over_what_was_read;
use super::signed::{by_agent, name_there};
use super::thrown_away::Ends;
use super::{ANY, held, refused};
use crate::bound_privacy::Reader;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::Orgs;
use crate::org::members::{Membership, write_private};
use crate::org::routes::beside;
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::{Asker, Wants};

/// The folder of what is kept of them, in the organization's own.
pub(super) const FOLDER: &str = "shared";
/// What the name of one begins with on this computer.
const PREFIX: &str = "shared-";

/// What is kept of one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Known {
    /// The revision each was told of last, by the agent's id. The owner's stands under no id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub told: BTreeMap<String, u64>,
    /// The chat it belongs to, where it is one's: the list of all there is does not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<Edit>,
    /// This member can read it no more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// It was this member's own, and is to be there no more ([`super::thrown_away`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<Ends>,
}

impl Known {
    /// Whether there is something to be done about it that this computer does by itself.
    pub(super) fn is_waiting(&self) -> bool {
        self.waits.is_some() || self.ends.is_some()
    }
}

/// What an agent changed that is not there yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Edit {
    pub agent_id: String,
    /// The fields it changed. Contact details are in them until they are sent: which of them
    /// stand there already is known to the server alone.
    pub fields: Map<String, Value>,
    /// The revision it had read.
    pub base_revision: u64,
    pub since: i64,
    /// What somebody made there does not go together with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Conflict>,
    /// Why it did not get there when it was last tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// The refusal its owner was told of last, by its code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_of: Option<String>,
}

impl Edit {
    /// What the same agent wrote since goes along. It is one change then, made from the earlier
    /// revision of the two: what others changed in between stands in both sides of it. After a
    /// conflict the agent has seen what the others made, and what it writes now is all it wants.
    fn then(self, next: Self) -> Self {
        if self.conflict.is_some() {
            return next;
        }
        let mut fields = self.fields;
        fields.extend(next.fields);
        Self {
            fields,
            base_revision: self.base_revision.min(next.base_revision),
            since: self.since,
            ..next
        }
    }

    pub(super) fn text(&self, name: &str) -> &str {
        self.fields
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// Whose words they are is whose they are to see, to send and to give up, and the owner's.
    pub(super) fn is_of(&self, asker: &Asker) -> bool {
        match &asker.0 {
            Reader::Agent { agent_id, .. } => self.agent_id == *agent_id,
            reader => *reader == Reader::Owner,
        }
    }
}

/// What one is called on this computer. It is the same for as long as this computer belongs to
/// the organization, whatever becomes of the artifact.
pub(super) fn local_id(org_id: &str, id: &str) -> String {
    let named = sha256_hex(format!("{org_id}\n{id}").as_bytes());
    format!("{PREFIX}{}", &named[..24])
}

fn not_kept(why: impl std::fmt::Display) -> OrgRefusal {
    OrgRefusal::new(
        503,
        "not_kept",
        format!("This could not be written down: {why}"),
    )
}

/// What is kept of the artifacts of others in one organization: a small file for each.
#[derive(Clone)]
pub(super) struct Theirs {
    org_id: String,
    dir: PathBuf,
    /// One change of what is known of the organizations' artifacts at a time.
    one: Arc<Mutex<()>>,
}

impl Theirs {
    pub(super) fn of(orgs: &Orgs, org_id: &str) -> Result<Self, OrgRefusal> {
        let folder = orgs
            .folder(org_id)
            .ok_or_else(|| not_kept("this Host keeps no data"))?;
        Ok(Self {
            org_id: org_id.to_owned(),
            dir: folder.join(FOLDER),
            one: orgs.desk().files.clone(),
        })
    }

    /// Whether this reader was told of one that is not for this member any more.
    pub(super) fn is_gone_for(&self, id: &str, asker: &Asker) -> bool {
        let known = self.get(id);
        known.gone
            && known
                .told
                .contains_key(asker.0.agent_id().unwrap_or_default())
    }

    /// The ids there of those something is kept of.
    pub(super) fn ids(&self) -> Vec<String> {
        let files = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let named = files.filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            name.strip_suffix(".json")
                .filter(|id| valid(id))
                .map(str::to_owned)
        });
        named.collect()
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub(super) fn get(&self, id: &str) -> Known {
        let bytes = Some(id)
            .filter(|id| valid(id))
            .and_then(|id| fs::read(self.path(id)).ok());
        let known = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        known.unwrap_or_default()
    }

    /// Changes what is kept of one. Where that is nothing, its file goes.
    pub(super) fn change<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Known) -> T,
    ) -> Result<T, OrgRefusal> {
        if !valid(id) {
            return Err(no_such_artifact());
        }
        let _one = held(&self.one);
        let before = self.get(id);
        let mut known = before.clone();
        let said = change(&mut known);
        if known == before {
            return Ok(said);
        }
        if known == Known::default() {
            fs::remove_file(self.path(id)).map_err(not_kept)?;
            return Ok(said);
        }
        crate::crash_hook::ensure_private_dir(&self.dir).map_err(not_kept)?;
        let bytes = serde_json::to_vec(&known).map_err(not_kept)?;
        write_private(&self.path(id), &bytes).map_err(not_kept)?;
        Ok(said)
    }

    /// The same beside the runtime.
    pub(super) async fn note<T: Send + 'static>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Known) -> T + Send + 'static,
    ) -> Result<T, OrgRefusal> {
        let (theirs, id) = (self.clone(), id.to_owned());
        beside(move || theirs.change(&id, change)).await
    }

    /// This member can read it no more, or can again. Only what something is kept of is written
    /// down for that.
    pub(super) fn is_gone(&self, id: &str, gone: bool) -> Result<(), OrgRefusal> {
        self.change(id, |known| {
            if *known != Known::default() {
                known.gone = gone;
            }
        })
    }

    /// The one that goes by this name here.
    pub(super) fn named(&self, local: &str) -> Option<String> {
        let is = |id: &String| local_id(&self.org_id, id) == local;
        local
            .starts_with(PREFIX)
            .then(|| self.ids().into_iter().find(is))?
    }
}

/// What whoever asks is told of one beside what stands in it: what it is called here, and how
/// what they wrote into it stands. `None`: nothing is kept of it.
pub(super) fn beside_it(
    app: &App,
    asker: &Asker,
    org_id: &str,
    id: &str,
) -> Option<Map<String, Value>> {
    let known = Theirs::of(&app.org, org_id).ok()?.get(id);
    if known == Known::default() {
        return None;
    }
    let mut said = Map::new();
    said.insert("local_id".to_owned(), json!(local_id(org_id, id)));
    if let Some(edit) = known.waits.filter(|edit| edit.is_of(asker)) {
        said.insert("org_sync".to_owned(), told(app, org_id, id, Some(&edit)));
    }
    Some(said)
}

/// How what is written here into an artifact of others stands. `None`: nothing waits.
pub(super) fn told(app: &App, org_id: &str, id: &str, edit: Option<&Edit>) -> Value {
    let state = match edit {
        None => "live",
        Some(edit) if edit.conflict.is_some() => "conflict",
        Some(_) => "sending",
    };
    let mut said = json!({ "org_id": org_id, "org_artifact_id": id, "state": state });
    if let Some(edit) = edit {
        let by = app.fleet.directory().member_by_id(&edit.agent_id).cloned();
        let by = by.map(|agent| Author::Agent(agent.record.persona.clone()).to_string());
        said["pending"] =
            json!({ "base_revision": edit.base_revision, "author": by, "since": edit.since });
        if let Some(conflict) = &edit.conflict {
            said["conflict"] = json!(conflict);
        }
        if let Some(failed) = &edit.failed {
            said["failed"] = json!(failed);
        }
    }
    said
}

/// The names here of those that something of this computer's waits to go to.
pub(super) fn waiting(orgs: &Orgs, org_id: &str) -> Vec<String> {
    let Ok(theirs) = Theirs::of(orgs, org_id) else {
        return Vec::new();
    };
    let ids = theirs.ids().into_iter();
    let waiting = ids.filter(|id| theirs.get(id).is_waiting());
    waiting.map(|id| local_id(org_id, &id)).collect()
}

/// An artifact of others by its name here.
struct Found {
    org: Arc<Membership>,
    theirs: Theirs,
    id: String,
}

impl Found {
    fn by_name(app: &App, local: &str) -> Option<Self> {
        if !local.starts_with(PREFIX) {
            return None;
        }
        app.org.all().into_iter().find_map(|org| {
            let org_id = org.org_id();
            let theirs = Theirs::of(&app.org, &org_id).ok()?;
            // Of some no more is here than a file they show.
            let shows = || {
                let shown = Files::of(&app.org, &org_id).ok()?.artifacts();
                shown.into_iter().find(|id| local_id(&org_id, id) == local)
            };
            let id = theirs.named(local).or_else(shows)?;
            Some(Self { org, theirs, id })
        })
    }

    /// Whose name it goes under: the agent's that wrote it, for as long as it works there. One that
    /// was put away since has done what it was for, and what it wrote is sent all the same.
    fn agent(&self, app: &App, edit: &Edit) -> Result<Arc<Member>, String> {
        let directory = app.fleet.directory();
        let here = directory.member_by_id(&edit.agent_id);
        let here = here.filter(|agent| agent.record.deleted_at_ms.is_none());
        let agent = here.ok_or_else(|| "the agent is gone.".to_owned())?;
        let (of, org_id) = (agent.record.org_id.as_deref(), self.org.org_id());
        if !app.org.works_for(of, &org_id) {
            return Err(format!("the agent does not work for {org_id} any more."));
        }
        Ok(agent.clone())
    }

    /// Has what waits be there. What became of it is written down, whatever it was. `in_person`:
    /// its owner asked for it, and reads that in the answer.
    async fn settle(
        &self,
        app: &App,
        edit: Edit,
        how: How,
        in_person: bool,
    ) -> Result<(), OrgRefusal> {
        let org_id = self.org.org_id();
        let agent = match self.agent(app, &edit) {
            Ok(agent) => agent,
            Err(why) => {
                refused::is_the_owners(app, &org_id, &self.id, &edit, &why).await?;
                return self.theirs.note(&self.id, |known| known.waits = None).await;
            }
        };
        let reads = Reads::Inside {
            agent_id: edit.agent_id.clone(),
        };
        let opens = reads.opens(app, &self.org, &self.id).await;
        let is_open = matches!(opens, Ok(true));
        let made = match opens {
            Ok(true) => sent(app, &self.org, &self.id, &agent, &edit, how)
                .await
                .map(|_| ()),
            // It belongs to a chat that this agent has no part in any more.
            Ok(false) => Err(no_such_artifact()),
            Err(why) => Err(why),
        };
        let gone = is_open && made.as_ref().is_err_and(OrgRefusal::no_access);
        let base_revision = edit.base_revision;
        let left = match &made {
            Ok(()) => None,
            Err(why) if why.no_access() => {
                refused::stays_its_own(app, &agent, &org_id, &self.id, &edit).await?;
                None
            }
            Err(why) => {
                let edit = failed(edit, why);
                Some(match in_person {
                    true => edit,
                    false => refused::tells_of(app, &org_id, &self.id, edit, why).await,
                })
            }
        };
        let (agent_id, read) = (agent.record.agent_id.clone(), base_revision);
        let noted = self.theirs.note(&self.id, move |known| {
            known.waits = left;
            if gone {
                known.gone = true;
                // Whoever wrote into it knew it, and is told that it is gone.
                known.told.entry(agent_id).or_insert(read);
            }
        });
        noted.await?;
        made
    }

    /// Reads it once more. Where it is not for this member any longer, nothing of it stays.
    async fn read_again(self, app: &App) -> Result<(), OrgRefusal> {
        let meant = Meant {
            org: self.org,
            id: self.id,
            here: None,
        };
        match meant.read(app, "").await {
            Err(why) if !why.no_access() => Err(why),
            _ => Ok(()),
        }
    }
}

/// The same with why it did not get there.
fn failed(edit: Edit, why: &OrgRefusal) -> Edit {
    let conflict = (why.code == REVISION_CONFLICT).then(|| Conflict {
        org_revision: why
            .more
            .get("current_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        places: match why.more.get("conflicts").and_then(Value::as_array) {
            Some(places) => places
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            None => Vec::new(),
        },
    });
    Edit {
        conflict,
        failed: Some(why.code.clone()),
        ..edit
    }
}

/// How a change is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// For the first time.
    First,
    /// Once more: it may have got there without an answer.
    Again,
    /// Over whatever the others made.
    Over,
}

/// Answers what stands there then, and which contact details of the change were taken out.
async fn sent(
    app: &App,
    org: &Arc<Membership>,
    id: &str,
    agent: &Member,
    edit: &Edit,
    how: How,
) -> Result<(Value, TakenOut), OrgRefusal> {
    let (org, path, mut edit) = (org.clone(), format!("/v1/artifacts/{id}"), edit.clone());
    let by = by_agent(name_there(&app.org, &org.org_id(), &agent.record));
    beside(move || {
        let server = org.server();
        let refs = org.card()?.refs;
        if !refs && edit.fields.contains_key("version_label") {
            return Err(OrgRefusal::outdated());
        }
        let mut over = edit.base_revision;
        let read = || server.get(&format!("{path}/revisions/{over}"));
        let (fields, taken_out) = over_what_was_read(edit.fields, org.scrub(), read)?;
        edit.fields = fields;
        if how != How::First {
            let current = server.get(&path)?;
            let latest = current["revision"].as_u64();
            let latest = latest.ok_or_else(|| OrgRefusal::unreadable(server.base()))?;
            if latest != over && is_there(&server, &path, &edit, &current)? {
                return Ok((current, taken_out));
            }
            if how == How::Over {
                over = latest;
            }
        }
        let mut fields = edit.fields;
        if refs {
            fields.insert("on_conflict".to_owned(), json!("merge"));
            fields.extend(by);
        }
        let made = server.put_over(&path, &Value::Object(fields), over)?;
        Ok((made, taken_out))
    })
    .await
}

/// Whether all that was changed stands there already, by itself or put together with what others
/// made: then there is nothing left to send.
fn is_there(server: &Server, path: &str, edit: &Edit, current: &Value) -> Result<bool, OrgRefusal> {
    if edit
        .fields
        .iter()
        .all(|(name, value)| current[name] == *value)
    {
        return Ok(true);
    }
    let was = server.get(&format!("{path}/revisions/{}", edit.base_revision))?;
    let mut mine = was.clone();
    if let Some(mine) = mine.as_object_mut() {
        mine.extend(edit.fields.clone());
    }
    // A text that lies in a file is no text to be put together.
    let said = |wire: &Value| {
        let read = Said::from_wire(wire).filter(|read| read.text_in.is_none());
        read.map(|read| read.said)
    };
    let (Some(was), Some(mine), Some(theirs)) = (said(&was), said(&mine), said(current)) else {
        return Ok(false);
    };
    Ok(Said::merged(&was, &mine, &theirs).as_ref() == Ok(&theirs))
}

// ---- what is asked for -------------------------------------------------------------------------

/// What became of a change of an agent's.
pub(super) enum Written {
    /// The artifact as it is there now, and which contact details were taken out of the change.
    There(Value, TakenOut),
    /// It waits, for this reason.
    Waits(Edit, OrgRefusal),
}

/// An agent changes an artifact of somebody else's. What waited of its own before goes along.
/// `fields` are without everything that never leaves this computer.
pub(super) async fn write(
    app: &App,
    meant: &Meant,
    agent: &Member,
    fields: Map<String, Value>,
    read: u64,
) -> Result<Written, OrgRefusal> {
    let org_id = meant.org.org_id();
    let theirs = Theirs::of(&app.org, &org_id)?;
    let local = local_id(&org_id, &meant.id);
    let _one = app.org.desk().one(&local).lock_owned().await;
    let edit = Edit {
        agent_id: agent.record.agent_id.clone(),
        fields,
        base_revision: read,
        since: app.clock.now_ms(),
        conflict: None,
        failed: None,
        told_of: None,
    };
    let before = theirs.get(&meant.id).waits;
    // What another agent wrote is not told under this one's name: it goes by itself.
    let of_another = before
        .as_ref()
        .is_some_and(|before| before.agent_id != edit.agent_id);
    let (edit, how) = match before.filter(|_| !of_another) {
        Some(before) => (before.then(edit), How::Again),
        None => (edit, How::First),
    };
    match sent(app, &meant.org, &meant.id, agent, &edit, how).await {
        Ok((made, taken_out)) => {
            if !of_another {
                theirs.note(&meant.id, |known| known.waits = None).await?;
            }
            Ok(Written::There(made, taken_out))
        }
        Err(why) if why.passing() && !of_another => {
            let edit = failed(edit, &why);
            let waits = Some(edit.clone());
            theirs.note(&meant.id, |known| known.waits = waits).await?;
            app.org.desk().changed(&local);
            Ok(Written::Waits(edit, why))
        }
        Err(why) => Err(why),
    }
}

/// Looks at one because something of it waits, or because something was heard of it.
pub(super) async fn by_itself(
    app: &App,
    local: &str,
    heard: Option<u64>,
    _one: OwnedMutexGuard<()>,
) -> Result<(), OrgRefusal> {
    let Some(found) = Found::by_name(app, local) else {
        return Ok(());
    };
    let known = found.theirs.get(&found.id);
    if let Some(ends) = known.ends {
        return ends.finish(app, &found.org, found.theirs, found.id).await;
    }
    if let Some(edit) = known.waits {
        // Somebody has to choose, unless what the others have now goes together with it.
        let apart = edit.conflict.as_ref().map(|conflict| conflict.org_revision);
        if apart.is_some_and(|theirs| heard.is_none_or(|heard| heard <= theirs)) {
            return Ok(());
        }
        match found.settle(app, edit, How::Again, false).await {
            Err(why) if why.no_access() => return found.read_again(app).await,
            settled => settled?,
        }
    }
    if heard == Some(ANY) {
        found.read_again(app).await
    } else {
        Ok(())
    }
}

/// `POST /artifacts/<id>/org-sync` for one of these: what an agent changed is sent now, over what
/// others made (`over`), or is given up for that (`theirs`). `None`: there is no such one here.
pub(super) async fn decide(
    app: &App,
    asker: &Asker,
    local: &str,
    (over, theirs, stop): (bool, bool, bool),
) -> Option<Result<Value, OrgRefusal>> {
    let found = Found::by_name(app, local)?;
    Some(found.decided(app, asker, local, (over, theirs, stop)).await)
}

impl Found {
    async fn decided(
        &self,
        app: &App,
        asker: &Asker,
        local: &str,
        (over, theirs, stop): (bool, bool, bool),
    ) -> Result<Value, OrgRefusal> {
        let org_id = self.org.org_id();
        asker.may(app, Wants::Out(&org_id))?;
        let in_person = asker.0 == Reader::Owner;
        if stop {
            let why = "This artifact is somebody else's: only whoever shared it ends that.";
            return Err(OrgRefusal::new(403, "not_artifact_owner", why));
        }
        let _one = app.org.desk().one(local).lock_owned().await;
        let waits = self.theirs.get(&self.id).waits;
        let waits = waits.filter(|edit| edit.is_of(asker));
        let mut note = None;
        let sent = match waits {
            None => false,
            Some(_) if theirs => {
                self.theirs
                    .note(&self.id, |known| known.waits = None)
                    .await?;
                false
            }
            Some(edit) => match self
                .settle(
                    app,
                    edit,
                    if over { How::Over } else { How::Again },
                    in_person,
                )
                .await
            {
                Ok(()) => true,
                Err(why) if why.passing() => {
                    app.org.desk().changed(local);
                    note = Some(not_sent_yet(&org_id, &why));
                    false
                }
                Err(why) => return Err(why),
            },
        };
        let left = self
            .theirs
            .get(&self.id)
            .waits
            .filter(|edit| edit.is_of(asker));
        let mut said = json!({
            "ok": true, "artifact_id": local, "sent": sent,
            "org_sync": told(app, &org_id, &self.id, left.as_ref()),
        });
        if let Some(note) = note {
            said["note"] = json!(note);
        }
        Ok(said)
    }
}

pub(super) fn not_sent_yet(org_id: &str, why: &OrgRefusal) -> String {
    format!("Not sent yet. {}", why.later(org_id, "It is sent"))
}
