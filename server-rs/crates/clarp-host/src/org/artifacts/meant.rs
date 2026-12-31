//! The artifact somebody means who names one of an organization's: by the id it has there, or by
//! the one it has on this computer.

use std::sync::Arc;

use serde_json::Value;

use super::access::{Reads, no_such_artifact};
use super::media::Files;
use super::serve::files_of;
use super::{Shared, links};
use crate::bound_privacy::may_read;
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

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
        let org = app.org.reach(org_id);
        let org = org.ok_or_else(|| OrgRefusal::not_joined(org_id))?;
        if let Some(shared) = Shared::find(app, id)
            && let Some(link) = shared.link().filter(|link| link.org_id == org_id)
        {
            if link.org_artifact_id.is_empty() {
                let why = "This artifact is not there yet. It is sent when the organization's \
                           server can be reached.";
                return Err(OrgRefusal::new(409, "not_sent_yet", why));
            }
            let id = link.org_artifact_id;
            let here = Some(shared);
            return Ok(Self { org, id, here });
        }
        let named = clarp_org::artifact_id(id).filter(|known| known == id);
        let id = named.ok_or_else(no_such_artifact)?;
        let here = Shared::of_org(app, org_id, &id);
        Ok(Self { org, id, here })
    }

    /// Reads something of it at the organization, for whoever [`Meant::opens`] let in: `rest` is
    /// what follows its address. Where this member cannot read it any more, nothing that was kept
    /// of it stays.
    pub(super) async fn read(&self, app: &App, rest: &str) -> Result<Value, OrgRefusal> {
        let files = Files::of(&app.org, &self.org.org_id())?;
        let (org, id) = (self.org.clone(), self.id.clone());
        let path = format!("/v1/artifacts/{id}{rest}");
        let read = beside(move || match org.server().get(&path) {
            Err(why) if why.no_access() => {
                files.forget(&id)?;
                org.shelf.forget(&id);
                Err(why)
            }
            read => {
                let read = read?;
                org.shelf.is_at(&id, &read);
                files.shown_by(&id, files_of(&read))?;
                Ok(read)
            }
        });
        let read = read.await;
        if read.as_ref().is_err_and(OrgRefusal::no_access) {
            self.changed(app);
            return Err(no_such_artifact());
        }
        read
    }

    /// Something about it is another there than before: what this computer has of it follows.
    pub(super) fn changed(&self, app: &App) {
        if let Some(shared) = &self.here {
            app.org.desk().hears(&shared.artifact.artifact_id, super::ANY);
        }
    }

    /// Refuses whoever may not read what stands in it there. One that is not for them is one that
    /// is not there.
    pub(super) async fn opens(&self, app: &App, asker: &Asker) -> Result<Reads, OrgRefusal> {
        let reads = Reads::of(app, asker, &self.org.org_id())?;
        if reads.opens(app, &self.org, &self.id).await? {
            return Ok(reads);
        }
        Err(no_such_artifact())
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
