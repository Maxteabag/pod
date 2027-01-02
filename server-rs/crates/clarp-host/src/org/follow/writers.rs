//! Everybody whose words a turn about something new is given to read, and how far they are to be
//! trusted.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use clarp_kernel::artifacts::history::InOrg;
use clarp_org::{Outside, made_by};

use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::says::Somebody;
use crate::org::server::OrgRefusal;

/// By their ids there, as the organization knows them.
pub(super) struct Writers(BTreeMap<String, Outside>);

impl Writers {
    pub(super) async fn of(
        org: &Arc<Membership>,
        ids: BTreeSet<String>,
    ) -> Result<Self, OrgRefusal> {
        let org = org.clone();
        beside(move || {
            let server = org.server();
            let known = ids.into_iter().map(|id| {
                let from = match clarp_org::artifact_id(&id).filter(|plain| *plain == id) {
                    None => Outside::Guest,
                    Some(plain) => match server.member(&plain) {
                        // Whom its server does not tell this member of is nobody to be trusted.
                        Err(why) if matches!(why.status, 403 | 404) => Outside::Guest,
                        member => Outside::of_role(member?["role"].as_str().unwrap_or_default()),
                    },
                };
                Ok((id, from))
            });
            known.collect::<Result<_, OrgRefusal>>().map(Self)
        })
        .await
    }

    pub(super) fn from(&self, user_id: &str) -> Outside {
        self.0.get(user_id).copied().unwrap_or(Outside::Guest)
    }

    /// Who made a revision, in words.
    pub(super) fn names(&self, made: &InOrg) -> String {
        made_by(
            &made.name,
            Some(made.agent.as_str()),
            self.from(&made.user_id),
        )
    }

    /// The same for the owner, who is told of them in other words.
    pub(super) fn somebody(&self, made: &InOrg) -> Somebody {
        let agent = Some(made.agent.as_str());
        Somebody::new(&made.name, agent, self.from(&made.user_id))
    }

    /// The least trusted of them. Nobody at all is a guest.
    pub(super) fn least(&self) -> Outside {
        self.0
            .values()
            .copied()
            .reduce(Outside::and)
            .unwrap_or(Outside::Guest)
    }
}
