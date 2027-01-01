//! What becomes of an artifact at its organization once it is thrown away on this computer.
//!
//! One that is shared stays with those who read it there: the apps say so before its owner throws
//! it away. Where they had ended that it is shared, nothing of it is to stay. Nobody here knows of
//! it any more by then, so that is written down beside what is kept of the organization's other
//! artifacts ([`super::theirs`]), and is done by itself once the server answers. What others made
//! of it that was not saved here goes with it: it was thrown away whole.

use std::sync::Arc;

use clarp_kernel::artifacts::shared::Side;
use clarp_org::LinkState as State;
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedMutexGuard;

use super::theirs::{Known, Theirs, local_id};
use super::unshare::nobody_else;
use super::{ANY, Shared, closed};
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// That an artifact of this member's is to be there no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Ends {
    /// Nobody else could read it any more when it was thrown away here.
    was_closed: bool,
}

/// What is left to be done at its organization about an artifact that is being thrown away here.
pub(crate) struct LeftThere {
    /// Its name on the desk.
    local: String,
    /// Nobody looks at it before it is gone here.
    one: OwnedMutexGuard<()>,
}

impl LeftThere {
    /// It was thrown away here. Where that was refused it is here still, and is not to go there
    /// either: that is seen when it is looked at.
    pub(crate) fn goes_on(self, app: &App) {
        drop(self.one);
        app.org.desk().hears(&self.local, ANY);
    }
}

/// Somebody is about to throw this artifact away. An agent does not while its organization has it:
/// that others read it, and what they made of it, is its owner's to end.
pub(crate) async fn throws_away(
    app: &App,
    by: Side,
    artifact_id: &str,
) -> Result<Option<LeftThere>, OrgRefusal> {
    let link = Shared::find(app, artifact_id).and_then(|shared| shared.link());
    let Some(link) = link.filter(|link| link.is_there()) else {
        return Ok(None);
    };
    let org_id = &link.org_id;
    if by == Side::Agent {
        let why = format!(
            "This artifact is shared with the organization {org_id}, or the end of that is not \
             through yet. It can be thrown away here after that, which its owner is asked for \
             with: pod-admin org artifact unshare {artifact_id}."
        );
        let refused = OrgRefusal::new(409, "still_shared", why);
        return Err(refused.with("org_id", org_id.as_str()));
    }
    let State::Stopping { private } = link.state else {
        return Ok(None);
    };
    if !app.org.knows(org_id) {
        return Ok(None);
    }
    let local = local_id(org_id, &link.org_artifact_id);
    let one = app.org.desk().one(&local).lock_owned().await;
    let ends = Ends {
        was_closed: private,
    };
    let theirs = Theirs::of(&app.org, org_id)?;
    let noted = theirs.note(&link.org_artifact_id, move |known| known.ends = Some(ends));
    noted.await?;
    Ok(Some(LeftThere { local, one }))
}

impl Ends {
    /// Has it be there no more, where it was thrown away here, and forgets it.
    pub(super) async fn is_done(
        self,
        app: &App,
        org: &Arc<Membership>,
        theirs: Theirs,
        id: String,
    ) -> Result<(), OrgRefusal> {
        // Where it is still here, its own link has what is to be done about it.
        if Shared::of_org(app, &org.org_id(), &id).is_none() {
            let (orgs, org, id) = (app.org.clone(), org.clone(), id.clone());
            let gone = beside(move || {
                self.removes(&org, &id)?;
                closed(&orgs, &org, &id)
            });
            gone.await.inspect_err(|why| {
                if !why.passing() {
                    eprintln!(
                        "clarp-host: what was thrown away here is not removed at its \
                         organization: {why}"
                    );
                }
            })?;
        }
        theirs.note(&id, |known| *known = Known::default()).await
    }

    fn removes(self, org: &Membership, id: &str) -> Result<(), OrgRefusal> {
        let (server, path) = (org.server(), format!("/v1/artifacts/{id}"));
        if self.was_closed {
            match server.get(&format!("{path}/sharing")) {
                Err(why) if why.no_access() => return Ok(()),
                // Its owner has opened it to others again since, from another device.
                Ok(sharing) if !nobody_else(&sharing) => return Ok(()),
                sharing => {
                    sharing?;
                }
            }
        }
        match server.delete(&path) {
            Err(why) if why.no_access() => Ok(()),
            removed => removed.map(|_| ()),
        }
    }
}
