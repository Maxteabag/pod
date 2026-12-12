//! A branch points at a message, even when its agent owns no helpers.
//! The merged roster qualifies the source ID just as it qualifies agent IDs.
use crate::json::{self, Object};
use crate::protocol::{Agent, Message};
use crate::roster::Roster;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub agent_id: String,
    pub conversation_id: String,
    pub message_id: String,
}

impl Source {
    pub fn decode(row: &Object) -> Option<Self> {
        let from = row.get("branch_from")?.as_object()?;
        let value = Self {
            agent_id: json::string(from, "agent_id"),
            conversation_id: json::string(from, "conversation_id"),
            message_id: json::string(from, "message_id"),
        };
        (!value.agent_id.is_empty()
            && !value.conversation_id.is_empty()
            && !value.message_id.is_empty())
        .then_some(value)
    }

    pub fn refers_to(&self, agent: &Agent) -> bool {
        self.agent_id == agent.agent_id
            && self.conversation_id == agent.conversation_id
            && agent.moved_to.is_empty()
            && !agent.archived
    }
}

/// Optimistic rows have no durable cursor. Never silently move an
/// unavailable message's cut to a later reply.
pub fn eligible(m: &Message) -> bool {
    !m.id.is_empty()
        && !m.text.trim().is_empty()
        && m.revision > 0
        && !m.pending
        && !m.delivery_failed
        && !m.activity
        && !m.automated
        && m.tool_name.is_empty()
        && matches!(m.role.as_str(), "user" | "assistant")
}

impl Roster {
    /// Parent first, then independent child conversations. Never link across
    /// a contact rotation, a move, or to another Host's namesake.
    pub fn branch_links(&self, session: &str) -> Vec<&Agent> {
        let Some(current) = self.find(session) else {
            return vec![];
        };
        let parent = current.branch_from.as_ref().and_then(|from| {
            self.find_by_agent_id(&from.agent_id)
                .filter(|a| from.refers_to(a))
        });
        let mut links: Vec<_> = parent.into_iter().collect();
        links.extend(self.agents().iter().filter(|a| {
            a.moved_to.is_empty()
                && !a.archived
                && a.branch_from
                    .as_ref()
                    .is_some_and(|from| from.refers_to(current))
        }));
        links.retain(|a| a.session != session);
        links
    }
}
