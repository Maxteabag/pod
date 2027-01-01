//! The artifact somebody means who names one of an organization's: by the id it has there, or by
//! the one it has on this computer.

use std::sync::Arc;

use serde_json::Value;

use super::access::{Reads, no_such_artifact};
use super::media::Files;
use super::serve::files_of;
use super::theirs::{Theirs, local_id};
use super::{Shared, closed, links};
use crate::bound_privacy::may_read;
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::{beside, org_of};
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// What was once for this member. It is refused like one that never was, and says so.
fn no_longer_shared() -> OrgRefusal {
    let why = "This artifact is no longer shared with you.";
    OrgRefusal::new(404, "artifact_not_found", why)
}

pub(super) struct Meant {
    pub org: Arc<Membership>,
    /// Its id there.
    pub id: String,
    /// What it is on this computer, where it is one that is shared from here.
    pub here: Option<Shared>,
}

impl Shared {
    /// The artifact of this computer that is this one of the organization.
    pub(super) fn of_org(app: &App, org_id: &str, org_artifact_id: &str) -> Option<Self> {
        let is = |(_, link): &(String, clarp_org::OrgLink)| {
            link.org_id == org_id && link.org_artifact_id == org_artifact_id
        };
        let (id, _) = links(app).into_iter().find(is)?;
        Self::find(app, &id)
    }
}

impl Meant {
    pub(super) fn of(app: &App, org_id: &str, id: &str) -> Result<Self, OrgRefusal> {
        let org = org_of(app, org_id)?;
        if let Some(shared) = Shared::find(app, id)
            && let Some(link) = shared.link().filter(|link| link.org_id == org_id)
        {
            if link.org_artifact_id.is_empty() {
                let why = match link.is_refused() {
                    true => {
                        "This artifact is not there: when it was to be shared, that was refused."
                    }
                    false => "This artifact is not there yet. It is sent by itself.",
                };
                return Err(OrgRefusal::new(409, "not_sent_yet", why));
            }
            let id = link.org_artifact_id;
            let here = Some(shared);
            return Ok(Self { org, id, here });
        }
        // One of somebody else's has a name here too.
        let theirs = Theirs::of(&app.org, org_id)
            .ok()
            .and_then(|theirs| theirs.named(id));
        let named = || clarp_org::artifact_id(id).filter(|known| known == id);
        let id = theirs.or_else(named).ok_or_else(no_such_artifact)?;
        let here = Shared::of_org(app, org_id, &id);
        Ok(Self { org, id, here })
    }

    /// Reads something of it at the organization, for whoever [`Meant::opens`] let in: `rest` is
    /// what follows its address. Where this member cannot read it any more, nothing that was kept
    /// of it stays.
    pub(super) async fn read(&self, app: &App, rest: &str) -> Result<Value, OrgRefusal> {
        let org_id = self.org.org_id();
        let (files, theirs) = (
            Files::of(&app.org, &org_id)?,
            Theirs::of(&app.org, &org_id)?,
        );
        let (orgs, org, id) = (app.org.clone(), self.org.clone(), self.id.clone());
        let path = format!("/v1/artifacts/{id}{rest}");
        let read = beside(move || match org.server().get(&path) {
            Err(why) if why.no_access() => {
                closed(&orgs, &org, &id)?;
                Err(why)
            }
            read => {
                let read = read?;
                org.shelf.is_at(&id, &read);
                files.shown_by(&id, files_of(&read))?;
                theirs.is_gone(&id, false)?;
                Ok(read)
            }
        });
        let read = read.await;
        if read.as_ref().is_err_and(OrgRefusal::no_access) {
            self.changed(app);
            let known = Theirs::of(&app.org, &org_id)?.get(&self.id).gone;
            return Err(if known {
                no_longer_shared()
            } else {
                no_such_artifact()
            });
        }
        read
    }

    /// What its owner knows it by: what it is called here, or at the organization where it is none
    /// of this computer's. Refuses where that cannot be had: nobody is asked about one without
    /// being told which it is.
    pub(super) async fn title(&self) -> Result<String, OrgRefusal> {
        let says = |title: &&str| !title.trim().is_empty();
        let here = self
            .here
            .as_ref()
            .map(|shared| shared.artifact.title.as_str());
        if let Some(title) = here.filter(says) {
            return Ok(title.to_owned());
        }
        let (server, path) = (self.org.server(), format!("/v1/artifacts/{}", self.id));
        let there = beside(move || server.get(&path)).await?;
        let title = there["title"].as_str().filter(says);
        title.map(str::to_owned).ok_or_else(|| {
            let why = "What this artifact is called is not known, so its owner cannot be asked \
                       about it.";
            OrgRefusal::new(409, "title_unknown", why)
        })
    }

    /// Something about it is another there than before: what this computer has of it follows.
    pub(super) fn changed(&self, app: &App) {
        let org_id = self.org.org_id();
        let waits = |theirs: Theirs| theirs.get(&self.id).waits.is_some();
        if let Some(shared) = &self.here {
            app.org
                .desk()
                .hears(&shared.artifact.artifact_id, super::ANY);
        } else if Theirs::of(&app.org, &org_id).is_ok_and(waits) {
            app.org
                .desk()
                .hears(&local_id(&org_id, &self.id), super::ANY);
        }
    }

    /// Refuses whoever may not read what stands in it there. One that is not for them is one that
    /// is not there.
    pub(super) async fn opens(&self, app: &App, asker: &Asker) -> Result<Reads, OrgRefusal> {
        let reads = Reads::of(app, asker, &self.org.org_id())?;
        if reads.opens(app, &self.org, &self.id).await? {
            return Ok(reads);
        }
        let theirs = Theirs::of(&app.org, &self.org.org_id())?;
        let known = theirs.is_gone_for(&self.id, asker);
        Err(if known {
            no_longer_shared()
        } else {
            no_such_artifact()
        })
    }

    /// Whether whoever asks reads what stands in it there (`true`), or has to do with it only
    /// because it is an artifact of theirs on this computer. Everybody else is refused.
    pub(super) async fn is_for(&self, app: &App, asker: &Asker) -> Result<bool, OrgRefusal> {
        match self.opens(app, asker).await {
            Ok(_) => Ok(true),
            Err(why) if why.passing() => Err(why),
            Err(why) => {
                let here = self.here.as_ref();
                let theirs = here.is_some_and(|here| may_read(&asker.0, &here.member.record));
                if theirs { Ok(false) } else { Err(why) }
            }
        }
    }
}
