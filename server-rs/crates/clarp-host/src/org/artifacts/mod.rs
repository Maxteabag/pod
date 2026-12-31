//! Artifacts of this computer that an organization has too.
//!
//! One is shared once, and from then on sent again whenever it changes. Where it is there, and
//! what was last sent, stands on the artifact itself ([`clarp_org::OrgSync`]). Each version is
//! sent on top of the last one this computer sent. What somebody there wrote since is not
//! written over until whoever shares it says so.

mod outgoing;
mod routes;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::shared::Linked;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use clarp_org::{Asking, Held, OrgSync, Push};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use outgoing::Outgoing;
pub(super) use outgoing::TakenOut;
pub(super) use routes::routes;

use super::routes::{beside, text};
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use crate::bound_privacy::{OTHER_ORG, Reader, may_read};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::library::{self, Want};

/// How long a push that did not get through waits before it is tried again: at first, and at
/// most.
const AGAIN_FIRST: Duration = Duration::from_secs(5);
const AGAIN_MOST: Duration = Duration::from_secs(120);

/// The artifacts that are shared, as they are kept up to date.
#[derive(Default)]
pub(crate) struct Desk {
    /// One change of one artifact's sharing at a time.
    one: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Those being sent on their own now, and whether each changed again meanwhile.
    sending: Mutex<HashMap<String, bool>>,
    /// Where an agent's thread says which of its shared artifacts changed.
    news: OnceLock<UnboundedSender<String>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    /// A shared artifact says something else than before.
    pub(crate) fn changed(&self, artifact_id: &str) {
        if let Some(news) = self.news.get() {
            let _ = news.send(artifact_id.to_string());
        }
    }

    fn one(&self, artifact_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut one = held(&self.one);
        // Whoever holds or waits for a lock has it too.
        one.retain(|_, lock| Arc::strong_count(lock) > 1);
        one.entry(artifact_id.to_string()).or_default().clone()
    }

    /// Whether this one has to be sent from here on by whoever asks. Where it is being sent
    /// already, that goes on once more.
    fn begins(&self, artifact_id: &str) -> bool {
        let mut sending = held(&self.sending);
        match sending.get_mut(artifact_id) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                sending.insert(artifact_id.to_string(), false);
                true
            }
        }
    }

    /// Whether it has to be sent once more; it is over where it has not.
    fn goes_on(&self, artifact_id: &str, must: bool) -> bool {
        let mut sending = held(&self.sending);
        let on = must || sending.get(artifact_id) == Some(&true);
        if on {
            sending.insert(artifact_id.to_string(), false);
        } else {
            sending.remove(artifact_id);
        }
        on
    }
}

// ---- on its own --------------------------------------------------------------------------------

/// Keeps shared artifacts up to date for as long as the Host runs. What changed while it did not
/// is sent now.
pub fn start(app: &App) {
    let (news, mut told) = unbounded_channel();
    if app.org.desk().news.set(news).is_err() {
        return;
    }
    look(app, |_| true);
    let app = app.clone();
    tokio::spawn(async move {
        while let Some(artifact_id) = told.recv().await {
            if app.org.desk().begins(&artifact_id) {
                let app = app.clone();
                tokio::spawn(async move { keep_sent(&app, &artifact_id).await });
            }
        }
    });
}

/// Looks at every artifact shared with an organization `which` names.
pub(super) fn look(app: &App, which: impl Fn(&str) -> bool) {
    for member in &app.fleet.directory().members {
        let view = member.agent.view();
        let shared = view.books.artifacts.artifacts().filter(|artifact| {
            let of = artifact.org_sync.as_ref().map(|sync| &sync["org_id"]);
            of.and_then(Value::as_str).is_some_and(&which)
        });
        for artifact in shared {
            app.org.desk().changed(&artifact.artifact_id);
        }
    }
}

async fn keep_sent(app: &App, artifact_id: &str) {
    let desk = app.org.desk();
    let mut wait = AGAIN_FIRST;
    loop {
        let sent = send_itself(app, artifact_id).await;
        let again = sent.is_err_and(|why| why.passing());
        if again {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(AGAIN_MOST);
        }
        if !desk.goes_on(artifact_id, again) {
            return;
        }
    }
}

/// Sends an artifact that changed, where it is one that is sent on its own.
async fn send_itself(app: &App, artifact_id: &str) -> Result<(), OrgRefusal> {
    let lock = app.org.desk().one(artifact_id);
    let _one = lock.lock().await;
    let Some(shared) = Shared::find(app, artifact_id) else {
        return Ok(());
    };
    let Some(sync) = shared.sync() else {
        return Ok(());
    };
    if !sync.auto_push || sync.conflict.is_some() {
        return Ok(());
    }
    shared.push(app, sync, Asking::Itself).await.map(|_| ())
}

// ---- by hand -----------------------------------------------------------------------------------

/// `POST /artifacts/<id>/share-to-org` `{org_id, auto_push, scope, source_room_id}`: shares an
/// artifact with an organization. One that is shared there already is brought up to date.
pub(crate) async fn share(
    app: &App,
    asker: &Asker,
    artifact_id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    let org_id = text(asked, "org_id");
    if org_id.is_empty() {
        let why = "Say which organization to share it with (org_id).";
        return Err(OrgRefusal::new(400, "org_id_required", why));
    }
    asker.may(app, Wants::Into(&org_id))?;
    let auto_push = truth(asked, "auto_push")?;
    let lock = app.org.desk().one(artifact_id);
    let _one = lock.lock().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(no_such_artifact)?;
    shared.may(asker, &org_id)?;
    if let Some(mut sync) = shared.sync() {
        if sync.org_id == org_id {
            sync.auto_push = auto_push.unwrap_or(sync.auto_push);
            return shared.push(app, sync, Asking::ByHand).await.map(Sent::said);
        }
        // Where it was shared with one this computer has left, nothing can be sent any more.
        if app.org.knows(&sync.org_id) {
            let why = format!(
                "This artifact is shared with the organization {} already. End that first: \
                 pod-admin org artifact sync {artifact_id} --stop.",
                sync.org_id
            );
            return Err(OrgRefusal::new(409, "already_shared", why).with("org_id", sync.org_id));
        }
    }
    let made = shared.first(app, &org_id, auto_push.unwrap_or(true), asked);
    made.await.map(Sent::said)
}

/// `POST /artifacts/<id>/org-sync` `{auto_push, push, over, stop, org_id}`: sends a shared
/// artifact now, changes whether it is sent on its own, or ends that it is shared. The
/// organization keeps what it has. One that is shared with another than `org_id` is left as it is.
pub(crate) async fn change(
    app: &App,
    asker: &Asker,
    artifact_id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    let (auto_push, push) = (truth(asked, "auto_push")?, truth(asked, "push")?);
    let (over, stop) = (truth(asked, "over")?, truth(asked, "stop")?);
    let lock = app.org.desk().one(artifact_id);
    let _one = lock.lock().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(no_such_artifact)?;
    let Some(mut sync) = shared.sync() else {
        let why = "This artifact is shared with no organization: pod-admin org artifact share.";
        return Err(OrgRefusal::new(409, "not_shared", why));
    };
    asker.may(app, Wants::Into(&sync.org_id))?;
    let meant = text(asked, "org_id");
    if !meant.is_empty() && meant != sync.org_id {
        let why = format!(
            "This artifact is shared with {}, and not with {meant}.",
            sync.org_id
        );
        return Err(OrgRefusal::new(409, "not_shared", why));
    }
    if stop == Some(true) {
        shared.keep(None).await?;
        return Ok(json!({
            "ok": true,
            "artifact_id": artifact_id,
            "org_sync": null,
            "sent": false,
            "was_shared_as": sync.org_artifact_id,
        }));
    }
    shared.may(asker, &sync.org_id)?;
    sync.auto_push = auto_push.unwrap_or(sync.auto_push);
    if !push.unwrap_or(auto_push != Some(false) || over == Some(true)) {
        shared.keep(Some(&sync)).await?;
        return Ok(Sent::nothing(artifact_id, sync).said());
    }
    let asking = match over {
        Some(true) => Asking::Over,
        _ => Asking::ByHand,
    };
    shared.push(app, sync, asking).await.map(Sent::said)
}

fn no_such_artifact() -> OrgRefusal {
    OrgRefusal::new(404, "artifact_not_found", "There is no such artifact here.")
}

fn truth(asked: &Map<String, Value>, key: &str) -> Result<Option<bool>, OrgRefusal> {
    match asked.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(truth)) => Ok(Some(*truth)),
        Some(_) => {
            let why = format!("{key} has to be true or false.");
            Err(OrgRefusal::new(400, "invalid_request", why))
        }
    }
}

// ---- one artifact ------------------------------------------------------------------------------

/// An artifact here, and whose it is.
struct Shared {
    member: Arc<Member>,
    artifact: Artifact,
}

/// What came of sending one.
struct Sent {
    artifact_id: String,
    sync: OrgSync,
    sent: bool,
    taken_out: TakenOut,
}

impl Sent {
    fn nothing(artifact_id: &str, sync: OrgSync) -> Self {
        Self {
            artifact_id: artifact_id.to_string(),
            sync,
            sent: false,
            taken_out: TakenOut::default(),
        }
    }

    fn said(self) -> Value {
        json!({
            "ok": true,
            "artifact_id": self.artifact_id,
            "org_sync": self.sync,
            "sent": self.sent,
            "taken_out": self.taken_out.row(),
        })
    }
}

/// Whether an artifact of this agent would cross from one organization into another.
fn crosses(record: &AgentRecord, org_id: &str) -> Option<OrgRefusal> {
    let other = record.org_id.as_deref().is_some_and(|of| of != org_id);
    let why = "This artifact is from an agent that works for another organization, and stays with \
               it.";
    other.then(|| OrgRefusal::new(403, OTHER_ORG, why))
}

impl Shared {
    fn find(app: &App, artifact_id: &str) -> Option<Self> {
        let member = library::holder_of(app, artifact_id)?;
        let artifact = member
            .agent
            .view()
            .books
            .artifacts
            .get(artifact_id)
            .cloned()?;
        Some(Self { member, artifact })
    }

    fn sync(&self) -> Option<OrgSync> {
        serde_json::from_value(self.artifact.org_sync.clone()?).ok()
    }

    /// Whether this one may have it sent there. What an agent with a provider of its own says is
    /// kept to that provider: only the owner in person has it leave.
    fn may(&self, asker: &Asker, org_id: &str) -> Result<(), OrgRefusal> {
        let record = &self.member.record;
        if let Some(refused) = crosses(record, org_id) {
            return Err(refused);
        }
        if record.bound() && asker.0 != Reader::Owner {
            let why = format!(
                "{} works with a model provider of its own: only the owner in person shares what \
                 it made.",
                record.persona
            );
            return Err(OrgRefusal::new(403, "owner_only", why));
        }
        // Whoever may not read it does not have it sent. The guard at the routes refuses that
        // before it comes this far; nothing leaves by a way that leads past the guard either.
        if !may_read(&asker.0, record) {
            let why = "This artifact is from an agent on the other side of the line: what the \
                       owner's own agents make, and what the agents of an organization make, is \
                       shared by the owner or by an agent on the same side.";
            return Err(OrgRefusal::new(403, OTHER_ORG, why));
        }
        Ok(())
    }

    /// Writes down on the artifact where it is shared.
    async fn keep(&self, sync: Option<&OrgSync>) -> Result<(), OrgRefusal> {
        let sync = sync.map(serde_json::to_value).transpose();
        let sync = sync.map_err(|why| OrgRefusal::new(500, "not_kept", why.to_string()))?;
        let want = Want::Linked {
            artifact_id: self.artifact.artifact_id.clone(),
            linked: Box::new(Linked {
                link: sync,
                ..Linked::default()
            }),
            texts: Vec::new(),
        };
        let done = self.member.agent.artifact(want).await?;
        done.map_err(|_| no_such_artifact()).map(|_| ())
    }

    async fn outgoing(&self, app: &App) -> Result<Outgoing, OrgRefusal> {
        let page = match &self.artifact.page {
            Some(page) => Some(library::page_of(app, page).await.ok_or_else(|| {
                let why = "The report's page is no longer on this computer.";
                OrgRefusal::new(409, "file_gone", why)
            })?),
            None => None,
        };
        let view = self.member.agent.view();
        Outgoing::of(&self.artifact, page, &view.books.media)
    }

    /// Makes it in the organization.
    async fn first(
        &self,
        app: &App,
        org_id: &str,
        auto_push: bool,
        asked: &Map<String, Value>,
    ) -> Result<Sent, OrgRefusal> {
        let member = app.org.reach(org_id);
        let member = member.ok_or_else(|| OrgRefusal::not_joined(org_id))?;
        let mut outgoing = self.outgoing(app).await?;
        let digest = outgoing.digest();
        let scope = match text(asked, "scope") {
            scope if scope.is_empty() => "org".to_string(),
            scope => scope,
        };
        let room = text(asked, "source_room_id");
        // An agent that works for the organization is known there by its name. That the owner's
        // own agent made it is theirs to tell.
        let theirs = self.member.record.org_id.is_some();
        let by = theirs.then(|| self.member.record.persona.clone());
        let (server, blobs) = (member.server(), app.blobs.clone());
        let (made, media, taken_out) = beside(move || {
            let mut media = std::collections::BTreeMap::new();
            let mut fields = outgoing.sent(&server, blobs.as_ref(), &mut media)?;
            fields.insert("scope".into(), json!(scope));
            if !room.is_empty() {
                fields.insert("source_room_id".into(), json!(room));
            }
            if let Some(by) = by {
                fields.insert("source_agent".into(), json!(by));
            }
            let made = server.post("/v1/artifacts", &Value::Object(fields))?;
            Ok((made, media, outgoing.taken_out))
        })
        .await?;
        let named = made["id"].as_str().and_then(clarp_org::artifact_id);
        let (Some(org_artifact_id), Some(revision)) = (named, made["revision"].as_u64()) else {
            return Err(OrgRefusal::unreadable(member.server().base()));
        };
        let mut sync = OrgSync {
            org_id: org_id.to_string(),
            org_artifact_id,
            auto_push,
            media,
            ..OrgSync::default()
        };
        sync.pushed(revision, &digest);
        self.keep(Some(&sync)).await?;
        // What it was changed to while it was sent is looked at once it is known to be shared.
        app.org.desk().changed(&self.artifact.artifact_id);
        Ok(Sent {
            artifact_id: self.artifact.artifact_id.clone(),
            sync,
            sent: true,
            taken_out,
        })
    }

    /// Sends it as it is now, and writes down what came of that.
    async fn push(&self, app: &App, mut sync: OrgSync, asking: Asking) -> Result<Sent, OrgRefusal> {
        let done = self.sent(app, &mut sync, asking).await;
        if let Err(why) = &done {
            let theirs = why.more.get("current_revision").and_then(Value::as_u64);
            match theirs.filter(|_| why.code == "revision_conflict") {
                Some(theirs) => sync.conflicted(theirs),
                None => sync.failed = Some(why.code.clone()),
            }
        }
        if self.sync().as_ref() != Some(&sync) {
            self.keep(Some(&sync)).await?;
        }
        match done {
            Ok((sent, taken_out)) => Ok(Sent {
                sent,
                taken_out,
                ..Sent::nothing(&self.artifact.artifact_id, sync)
            }),
            Err(why) => match sync.conflict {
                Some(conflict) => {
                    if asking == Asking::Itself {
                        self.tell(&sync, conflict.org_revision).await;
                    }
                    Err(self.changed_there(&sync, conflict.org_revision))
                }
                None => Err(why),
            },
        }
    }

    /// Whether anything was sent, and what was taken out of it.
    async fn sent(
        &self,
        app: &App,
        sync: &mut OrgSync,
        asking: Asking,
    ) -> Result<(bool, TakenOut), OrgRefusal> {
        // The agent may have come to work for somebody else since.
        if let Some(refused) = crosses(&self.member.record, &sync.org_id) {
            return Err(refused);
        }
        let member = app.org.reach(&sync.org_id);
        let member = member.ok_or_else(|| OrgRefusal::not_joined(&sync.org_id))?;
        let mut outgoing = self.outgoing(app).await?;
        let digest = outgoing.digest();
        let expected_revision = match sync.push(&digest, asking) {
            Push::Send { expected_revision } => expected_revision,
            Push::Held(Held::Conflict) => {
                let theirs = sync.conflict.map(|conflict| conflict.org_revision);
                let why = OrgRefusal::new(409, "revision_conflict", "");
                return Err(why.with("current_revision", json!(theirs)));
            }
            Push::Unchanged | Push::Held(Held::ByHand) => {
                sync.failed = None;
                return Ok((false, TakenOut::default()));
            }
        };
        let (server, blobs) = (member.server(), app.blobs.clone());
        let path = format!("/v1/artifacts/{}", sync.org_artifact_id);
        let mut media = std::mem::take(&mut sync.media);
        let (made, media, taken_out) = beside(move || {
            let fields = outgoing.sent(&server, blobs.as_ref(), &mut media);
            let made = fields.and_then(|mut fields| {
                // One that is of no file any more says so.
                fields.entry("media_id").or_insert(Value::Null);
                server.put_over(&path, &Value::Object(fields), expected_revision)
            });
            Ok((made, media, outgoing.taken_out))
        })
        .await?;
        // What was uploaded is there also when the rest did not get through.
        sync.media = media;
        let revision = made?["revision"].as_u64();
        let revision = revision.ok_or_else(|| OrgRefusal::unreadable(member.server().base()))?;
        sync.pushed(revision, &digest);
        Ok((true, taken_out))
    }

    fn changed_there(&self, sync: &OrgSync, theirs: u64) -> OrgRefusal {
        let why = format!(
            "Somebody in the organization {org} has changed their copy of this artifact (revision \
             {theirs}). Yours is not sent over theirs. If it is to replace theirs: pod-admin org \
             artifact sync {id} --over.",
            org = sync.org_id,
            id = self.artifact.artifact_id,
        );
        OrgRefusal::new(409, "revision_conflict", why)
            .with("current_revision", theirs)
            .with("org_sync", json!(sync))
    }

    /// Tells the agent whose artifact it is, once, that it is no longer kept up to date. What
    /// somebody there wrote is no part of it.
    async fn tell(&self, sync: &OrgSync, theirs: u64) {
        let (id, org) = (&self.artifact.artifact_id, &sync.org_id);
        let message = Message {
            id: format!("u-org-sync-{id}-{theirs}"),
            text: format!(
                "Your artifact {id} is shared with the organization {org}, and somebody there has \
                 changed their copy (revision {theirs}). What you change is not sent over theirs \
                 any more. If yours is to replace it: pod-admin org artifact sync {id} --over. If \
                 you do not know which of the two should stand, ask the user."
            ),
            origin: Origin::Trigger {
                name: "automation".to_string(),
            },
            unminted: true,
            ..Message::default()
        };
        if let Err(why) = self.member.agent.send(message, Admission::Background).await {
            eprintln!(
                "clarp-host: an agent was not told that its shared artifact changed: {}",
                why.0
            );
        }
    }
}
