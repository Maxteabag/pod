//! What the agents of this computer are called at an organization.
//!
//! One that works for it is known there by its name. What the owner calls any other is told to
//! nobody there: what it writes is the member's own, who is known by the sign-in. The history here
//! keeps the name of each.

use clarp_kernel::artifacts::history::Author;
use serde_json::{Value, json};

use super::settle::Work;
use crate::fleet::AgentRecord;
use crate::org::Orgs;

/// The longest name an organization's server takes for an agent.
const NAME_MOST: usize = 80;

/// What an agent that works there writes in an artifact is told under this name, and known by it
/// again.
pub(in crate::org) fn told_as(persona: &str) -> String {
    persona.chars().take(NAME_MOST).collect()
}

/// The name this agent has at an organization. `None`: it does not work for that one.
pub(super) fn name_there(orgs: &Orgs, org_id: &str, agent: &AgentRecord) -> Option<String> {
    let works = orgs.works_for(agent.org_id.as_deref(), org_id);
    works.then(|| told_as(&agent.persona))
}

/// The field that says beside a change whose it is.
pub(super) fn by_agent(name: Option<String>) -> Option<(String, Value)> {
    Some(("updated_by_agent".to_owned(), json!(name?)))
}

impl Work {
    /// The name whoever wrote this has there. The history keeps an author by name: where it is not
    /// the artifact's own agent, everybody of that name has to work there.
    pub(super) fn name_there(&self, org_id: &str, by: &Author) -> Option<String> {
        let Author::Agent(name) = by else {
            return None;
        };
        let (orgs, holder) = (&self.app.org, &self.holder.record);
        if holder.persona == *name {
            return name_there(orgs, org_id, holder);
        }
        let directory = self.app.fleet.directory();
        let mut called = directory
            .all()
            .filter(|member| member.record.persona == *name)
            .map(|member| name_there(orgs, org_id, &member.record));
        let first = called.next()??;
        called.all(|name| name.is_some()).then_some(first)
    }
}
