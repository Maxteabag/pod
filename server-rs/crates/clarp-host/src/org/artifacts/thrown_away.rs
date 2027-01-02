//! What becomes of an artifact at its organization once it is thrown away on this computer, or is
//! gone with the agent that made it.
//!
//! One that is shared stays with those who read it there: the apps say so before its owner throws
//! it away. Where they had ended that it is shared, nothing of it is to stay. Nobody here knows of
//! it any more by then, so that is written down beside what is kept of the organization's other
//! artifacts ([`super::theirs`]), and is done by itself once the server answers. What others made
//! of it that was not saved here goes with it: it was thrown away whole.

use std::sync::Arc;

use clarp_kernel::artifacts::shared::Side;
use clarp_org::{Begun, First, LinkState as State, OrgLink, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::OwnedMutexGuard;

use super::begin::found;
use super::theirs::{Known, Theirs, local_id};
use super::unshare::nobody_else;
use super::{ANY, Shared, closed, holders, links, links_in};
use crate::edge::App;
use crate::fleet::Member;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// That an artifact of this member's is to be there no more.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Ends {
    /// Nobody else could read it any more when it was thrown away here.
    was_closed: bool,
    /// Whether it is there, and under which id, was not known here by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<Sent>,
}

/// What went out without an answer. What the organization made of it is found by this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Sent {
    /// What it was called here.
    artifact_id: String,
    /// Who was to read it.
    asked: Map<String, Value>,
    first: First,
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

    /// Writes down what is left to be done about one with this link, before it is gone here.
    /// `None`: nothing is.
    async fn of(app: &App, artifact_id: &str, link: &OrgLink) -> Result<Option<Self>, OrgRefusal> {
        let org_id = &link.org_id;
        let left = Ends::of(artifact_id, link).filter(|_| app.org.knows(org_id));
        let Some((id, ends)) = left else {
            return Ok(None);
        };
        let local = local_id(org_id, &id);
        let one = app.org.desk().one(&local).lock_owned().await;
        let theirs = Theirs::of(&app.org, org_id)?;
        let noted = theirs.note(&id, move |known| known.ends = Some(ends));
        noted.await?;
        Ok(Some(Self { local, one }))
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
    let Some(link) = link.filter(OrgLink::is_there) else {
        return Ok(None);
    };
    if by == Side::Agent {
        let org_id = &link.org_id;
        let why = format!(
            "This artifact is shared with the organization {org_id}, or the end of that is not \
             through yet. It can be thrown away here after that, which its owner is asked for \
             with: pod-admin org artifact unshare {artifact_id}."
        );
        let refused = OrgRefusal::new(409, "still_shared", why);
        return Err(refused.with("org_id", org_id.as_str()));
    }
    LeftThere::of(app, artifact_id, &link).await
}

/// This agent is about to be deleted, and everything it made is gone with it. One that was moved
/// to another computer has its artifacts there, and what is to be done about them too.
pub(crate) async fn goes_with(app: &App, member: &Member) -> Result<Vec<LeftThere>, OrgRefusal> {
    if member.agent.books_if_loaded().is_none()
        && let Err(why) = member.agent.queue().await
    {
        // It can be deleted also where nobody can read any more what it made.
        eprintln!(
            "clarp-host: what {} shared is not known, and it is being deleted: {}",
            member.record.session, why.0
        );
        return Ok(Vec::new());
    }
    let view = member.agent.view();
    if view.status.moved.is_some() {
        return Ok(Vec::new());
    }
    let mut left = Vec::new();
    for (artifact_id, link) in links_in(&view.books.artifacts) {
        left.extend(LeftThere::of(app, &artifact_id, &link).await?);
    }
    Ok(left)
}

impl Ends {
    /// What is left to be done about one with this link once it is not here any more, and the name
    /// that is written down under.
    fn of(artifact_id: &str, link: &OrgLink) -> Option<(String, Self)> {
        match &link.state {
            State::Stopping { private } => {
                let ends = Self {
                    was_closed: *private,
                    sent: None,
                };
                Some((link.org_artifact_id.clone(), ends))
            }
            State::Beginning(Begun {
                asked,
                sent: Some(first),
                ends: true,
                ..
            }) => {
                let sent = Sent {
                    artifact_id: artifact_id.to_owned(),
                    asked: asked.clone(),
                    first: first.clone(),
                };
                let ends = Self {
                    was_closed: false,
                    sent: Some(sent),
                };
                let named = sha256_hex(artifact_id.as_bytes());
                Some((format!("sent-{}", &named[..24]), ends))
            }
            _ => None,
        }
    }

    /// Its owner wants it gone whoever reads it.
    pub(super) fn for_all() -> Self {
        Self {
            was_closed: false,
            sent: None,
        }
    }

    /// Has it be there no more, where it is not on this computer, and forgets it.
    pub(super) async fn finish(
        self,
        app: &App,
        org: &Arc<Membership>,
        theirs: Theirs,
        id: String,
    ) -> Result<(), OrgRefusal> {
        // Where it is still here, its own link has what is to be done about it. That is seen only
        // while the books of its agent lie open.
        holders::open(app).await;
        if !self.is_here(app, &org.org_id(), &id) {
            let (app, org, id) = (app.clone(), org.clone(), id.clone());
            let gone = beside(move || {
                let Some(id) = self.there(&app, &org, id)? else {
                    return Ok(());
                };
                self.removes(&org, &id)?;
                closed(&app.org, &org, &id)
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

    fn is_here(&self, app: &App, org_id: &str, id: &str) -> bool {
        match &self.sent {
            None => Shared::of_org(app, org_id, id).is_some(),
            Some(sent) => links(app).iter().any(|(here, _)| *here == sent.artifact_id),
        }
    }

    /// Its id there. `None`: it never got there, or is not there any more.
    fn there(&self, app: &App, org: &Membership, id: String) -> Result<Option<String>, OrgRefusal> {
        let Some(Sent { asked, first, .. }) = &self.sent else {
            return Ok(Some(id));
        };
        let org_id = org.org_id();
        // One that says the same is on its way from here. Which of the two is there is known once
        // that one has its id.
        let same = |(_, link): &(String, OrgLink)| match &link.state {
            State::Beginning(begun) if link.org_id == org_id => begun
                .sent
                .as_ref()
                .is_some_and(|sent| (&sent.title, &sent.sha256) == (&first.title, &first.sha256)),
            _ => false,
        };
        if links(app).iter().any(same) {
            let why = "Another artifact that says the same is being shared from here.";
            return Err(OrgRefusal::new(503, "sharing_busy", why));
        }
        let made = found(app, org, &org.server(), (asked, first))?;
        Ok(made.and_then(|made| clarp_org::artifact_id(made["id"].as_str()?)))
    }

    fn removes(&self, org: &Membership, id: &str) -> Result<(), OrgRefusal> {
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
