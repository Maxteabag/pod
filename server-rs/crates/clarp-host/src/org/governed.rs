//! What governs the agents that one answer lists, resolved once for the whole list; and what an
//! agent is told of the organization it works for.

use std::collections::BTreeMap;

use clarp_org::EffectivePolicy;

use super::Orgs;
use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::AgentRecord;

impl Orgs {
    /// What an agent is told of the organization it works for: which one it is, and the rules it
    /// has for its agents, as last verified. The organization's own gateway says the rules
    /// itself. `None` for an agent that works for the owner alone.
    pub(crate) fn told_to(&self, record: &AgentRecord) -> Option<String> {
        let org_id = record.org_id.as_deref()?;
        let member = self.reach(org_id)?;
        let who = match clarp_org::plain_name(&member.joined().org_name).as_str() {
            "" => org_id.to_string(),
            name => format!("{name} ({org_id})"),
        };
        let mut told = format!(
            "You work for the organization {who}. Its rooms and shared artifacts are under \
             `pod-admin org`. The owner's own agents and those of other organizations are out of \
             your reach, and you are out of theirs: carry nothing between them."
        );
        if record.backend != clarp_backend::gateway::ID
            && let Some(bundle) = member.state.bundle()
        {
            let rules = EffectivePolicy::from_bundle(&bundle).mandatory_instructions();
            if !rules.is_empty() {
                told.push_str("\n\nIts rules for you:\n");
                told.push_str(&rules);
            }
        }
        Some(told)
    }
}

/// The Host's own routing, and that of each organization this computer has joined.
pub(crate) struct Governed {
    own: EffectiveGateway,
    own_org: Option<String>,
    own_active: bool,
    joined: BTreeMap<String, EffectiveGateway>,
}

impl Governed {
    pub(crate) fn of(app: &App) -> Self {
        let joined = app.org.members().into_iter().map(|member| {
            let org_id = member.org_id();
            let routing = app.routing_of(Some(&org_id));
            (org_id, routing)
        });
        Self {
            own: EffectiveGateway::for_app(app),
            own_org: app.org.host().org_id(),
            own_active: app.org_mcp_active(),
            joined: joined.collect(),
        }
    }

    /// What whoever governs this agent calls the model it runs on. `None` where they have no name
    /// for it, or are not known here.
    pub(crate) fn model_label(
        &self,
        record: &AgentRecord,
        backend: &str,
        model: &str,
    ) -> Option<String> {
        let routing = match record.org_id.as_deref() {
            None => Some(&self.own),
            Some(org_id) => self
                .joined
                .get(org_id)
                .or_else(|| (self.own_org.as_deref() == Some(org_id)).then_some(&self.own)),
        };
        routing?.model_label(backend, model)
    }

    /// Whether an organization decides which tools this agent's turns are started with.
    pub(crate) fn mcp_active(&self, record: &AgentRecord) -> bool {
        record.org_id.is_some() || self.own_active
    }
}
