//! Who may do what with an organization this computer belongs to.
//!
//! The owner may do everything. An agent that works for the organization reads and writes in it,
//! and in no other. One that works for the owner alone looks after what this computer belongs to
//! and brings things into an organization. It reads what is published there, where the organization
//! leaves that to its members and the owner has not turned it off. The rest stays with those who
//! work for the organization: what is said there, and who is there. Another organization's agent,
//! and a tool that cannot say whose turn it is, may do nothing.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;

use super::Orgs;
use super::server::{NOT_KEPT, OrgRefusal};
use crate::bound_privacy::{OTHER_ORG, Reader, reader_of};
use crate::client_control::{controlled, who_acts};
use crate::edge::{ApiError, App, Principal, turn_of};
use crate::fleet::Member;
use crate::own_device;
use crate::pairing::Device;
use crate::share_links::agents::whose_turn;
use crate::turn_identity::owners_turn;

/// What somebody wants with the organizations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wants<'a> {
    /// To change which ones this computer belongs to.
    Belong,
    /// To bring something into this one: a message, an artifact, an agent, a person.
    Into(&'a str),
    /// To read what is said and kept in this one.
    Out(&'a str),
    /// To read what is published in this one, for everybody there or for a group.
    Published(&'a str),
}

/// Whether this one may do that here.
pub(crate) fn allowed(orgs: &Orgs, reader: &Reader, wants: Wants<'_>) -> Result<(), OrgRefusal> {
    let of = match reader {
        Reader::Owner => return Ok(()),
        Reader::Agent { org_id, .. } => org_id.as_deref(),
        Reader::Unknown | Reader::Elsewhere => {
            let why = "Only the owner does this, or an agent from a turn of its own: this request \
                       does not say whose turn it is.";
            return Err(OrgRefusal::new(403, "owner_only", why));
        }
    };
    let personal = of.is_none();
    let elsewhere = "This agent works for another organization.";
    let stays = "Beside what is published there, an organization is read by the owner and by the \
                 agents that work for it. Ask one of those, or have an agent work for it: \
                 pod-admin org bind.";
    let closed = "Agents that work for the owner alone do not read what is published in this \
                  organization: it keeps that to its own, or the owner has turned it off. \
                  pod-admin org settings says which. Ask an agent that works for it.";
    let (may, why) = match wants {
        Wants::Belong => (
            personal,
            "An agent that works for an organization does not change which organizations this \
             computer belongs to.",
        ),
        Wants::Into(org_id) => (personal || orgs.works_for(of, org_id), elsewhere),
        Wants::Out(org_id) => (orgs.works_for(of, org_id), stays),
        Wants::Published(org_id) => {
            let org = orgs.reach(org_id).filter(|_| personal);
            let let_in = org.is_some_and(|org| org.personal_agent_read());
            let why = if personal { closed } else { elsewhere };
            (orgs.works_for(of, org_id) || let_in, why)
        }
    };
    if may {
        Ok(())
    } else {
        Err(OrgRefusal::new(403, OTHER_ORG, why))
    }
}

/// Who asks one of the organizations' routes, and what shows from which turn. A device stands here
/// that an agent paired, where it asks for the owner and they have still to say that it is theirs.
pub(crate) struct Asker(pub(crate) Reader, Option<String>, Option<Arc<Device>>);

impl FromRequestParts<App> for Asker {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let principal = parts.extensions.get::<Principal>().cloned();
        let reader = reader_of(app, principal.as_ref(), &parts.headers).await?;
        Ok(Self::of(app, principal.as_ref(), reader, &parts.headers))
    }
}

impl Asker {
    pub(crate) fn of(
        app: &App,
        principal: Option<&Principal>,
        reader: Reader,
        headers: &HeaderMap,
    ) -> Self {
        let device = principal.and_then(Principal::device_id);
        let device = device.filter(|_| reader == Reader::Owner);
        let device = device.and_then(|id| own_device::unconfirmed(app, id));
        Self(reader, turn_of(headers).map(str::to_owned), device)
    }

    /// Whether it is a device that does not do yet what an agent asks its owner for.
    pub(super) fn is_unconfirmed(&self) -> bool {
        self.2.is_some()
    }

    /// Refuses such a device, and has its owner asked whether it is theirs.
    pub(super) async fn is_confirmed(&self, app: &App) -> Result<(), OrgRefusal> {
        match &self.2 {
            Some(device) => Err(own_device::refused(app, device).await),
            None => Ok(()),
        }
    }

    /// Whether an agent asks in a turn that its owner began with a message of their own, and that
    /// nobody else's words were put into since. What it does there they told it to do, and they are
    /// not asked for it once more.
    pub(super) async fn is_told_to(&self, app: &App) -> Result<bool, OrgRefusal> {
        Ok(owners_turn(app, self.1.as_deref()).await?)
    }

    /// The agent or the janitor that asks, and whether its owner wrote to it in this turn, which
    /// still runs: the rule by which it makes a link. What somebody else wrote may have been put
    /// into such a turn too. Where an agent has an app ask, no turn shows that they did.
    pub(super) async fn is_written_to(&self, app: &App) -> Result<(Arc<Member>, bool), OrgRefusal> {
        if controlled() {
            let agent = self.who_acts(app).agent(app);
            let nobody = || OrgRefusal::new(403, "owner_only", "Only the owner does this.");
            return agent.map(|agent| (agent, false)).ok_or_else(nobody);
        }
        let whose = whose_turn(app, self.1.as_deref()).await;
        whose.map_err(|why| OrgRefusal::new(503, NOT_KEPT, why))
    }

    pub(crate) fn may(&self, app: &App, wants: Wants<'_>) -> Result<(), OrgRefusal> {
        allowed(&app.org, &self.0, wants)
    }

    /// Who does this: where an agent has an app do it, that agent, and on nobody's word.
    pub(super) fn who_acts(&self, app: &App) -> Self {
        let turn = self.1.clone().filter(|_| !controlled());
        Self(who_acts(app, &self.0), turn, None)
    }

    /// The same for what an agent asks its owner for. A device that they have still to say is theirs
    /// does none of it.
    pub(super) async fn who_asks(&self, app: &App) -> Result<Self, OrgRefusal> {
        self.is_confirmed(app).await?;
        Ok(self.who_acts(app))
    }

    /// The agent that asks, when it is one.
    pub(crate) fn agent(&self, app: &App) -> Option<Arc<Member>> {
        let directory = app.fleet.directory();
        directory.member_by_id(self.0.agent_id()?).cloned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fleet::AgentRecord;

    fn agent(org_id: Option<&str>) -> Reader {
        Reader::agent(&AgentRecord {
            agent_id: "id-agent".to_string(),
            session: "agent".to_string(),
            org_id: org_id.map(str::to_string),
            ..AgentRecord::default()
        })
    }

    #[test]
    fn each_does_with_an_organization_what_its_side_of_the_line_lets_it() {
        let orgs = Orgs::new();
        let may = |reader: &Reader, wants| {
            allowed(&orgs, reader, wants).map_err(|why| (why.status, why.code))
        };
        let (into, out) = (Wants::Into("org-alpha"), Wants::Out("org-alpha"));
        let published = Wants::Published("org-alpha");
        for wants in [Wants::Belong, into, out, published] {
            assert_eq!(may(&Reader::Owner, wants), Ok(()));
            for nobody in [Reader::Unknown, Reader::Elsewhere] {
                let refused = Err((403, "owner_only".to_string()));
                assert_eq!(may(&nobody, wants), refused);
            }
        }
        let refused = Err((403, OTHER_ORG.to_string()));
        let alphas = agent(Some("org-alpha"));
        assert_eq!(may(&alphas, Wants::Belong), refused);
        assert_eq!(may(&alphas, into), Ok(()));
        assert_eq!(may(&alphas, out), Ok(()));
        assert_eq!(may(&alphas, published), Ok(()));
        let betas = agent(Some("org-beta"));
        for wants in [Wants::Belong, into, out, published] {
            assert_eq!(may(&betas, wants), refused);
        }
        // The owner's own agent joins, invites and shares. It reads nothing of an organization that
        // does not say that it may.
        let personal = agent(None);
        assert_eq!(may(&personal, Wants::Belong), Ok(()));
        assert_eq!(may(&personal, into), Ok(()));
        assert_eq!(may(&personal, out), refused);
        assert_eq!(may(&personal, published), refused);
    }
}
