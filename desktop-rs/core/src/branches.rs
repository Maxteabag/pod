//! A branch points at a message, even when its agent owns no helpers.
//! The merged roster qualifies the source ID just as it qualifies agent IDs.
use crate::json::{self, Object};
use crate::protocol::{Agent, Message};
use crate::roster::Roster;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub agent_id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub message_revision: i64,
}

impl Source {
    pub fn decode(row: &Object) -> Option<Self> {
        let from = row.get("branch_from")?.as_object()?;
        let value = Self {
            agent_id: json::string(from, "agent_id"),
            conversation_id: json::string(from, "conversation_id"),
            message_id: json::string(from, "message_id"),
            message_revision: json::integer(from, "message_revision"),
        };
        (!value.agent_id.is_empty()
            && !value.conversation_id.is_empty()
            && !value.message_id.is_empty()
            && value.message_revision > 0)
            .then_some(value)
    }

    pub fn refers_to(&self, agent: &Agent) -> bool {
        self.agent_id == agent.agent_id
            && self.conversation_id == agent.conversation_id
            && agent.moved_to.is_empty()
            && !agent.archived
    }

    pub fn matches(&self, row: &Message) -> bool {
        row.id == self.message_id && row.revision == self.message_revision
    }
}

/// Only the displayed revision can be a cut. In particular a later reply
/// that shares an ID cannot replace an earlier one in an index lookup.
pub fn exact<'a>(rows: &'a [Message], id: &str, revision: i64) -> Option<&'a Message> {
    let mut same = rows.iter().filter(|row| row.id == id);
    let row = same.next()?;
    (row.revision == revision && eligible(row) && same.next().is_none()).then_some(row)
}

/// Optimistic rows have no durable cursor. Never silently move an
/// unavailable message's cut to a later reply.
pub fn eligible(m: &Message) -> bool {
    !m.id.is_empty()
        && !m.text.trim().is_empty()
        && m.revision > 0
        && !m.sent_here
        && !m.pending
        && !m.delivery_failed
        && !m.activity
        && m.send_state != "stopped"
        && !m.automated
        && !matches!(m.origin.as_str(), "agent" | "system")
        && !matches!(m.kind.as_str(), "live" | "error" | "tool")
        && m.turn_error.is_none()
        && m.tool_name.is_empty()
        && matches!(m.role.as_str(), "user" | "assistant")
}

/// A session-keyed adjacency list only for the agents participating in a
/// branch. A header redraw should not walk the entire fleet. Names and
/// activity may change without reordering the reader’s selected sibling.
pub(crate) type Links = HashMap<String, Vec<String>>;

fn index(agents: &[Agent]) -> Links {
    let mut out = Links::new();
    if !agents.iter().any(|a| a.branch_from.is_some()) {
        return out;
    }
    let mut by_id: HashMap<&str, Option<&Agent>> = HashMap::with_capacity(agents.len());
    for agent in agents {
        // Ambiguous IDs never resolve to the first matching chat.
        by_id
            .entry(&agent.agent_id)
            .and_modify(|item| *item = None)
            .or_insert(Some(agent));
    }
    for child in agents {
        let Some(source) = &child.branch_from else {
            continue;
        };
        if child.archived
            || child.role == "helper"
            || !child.parent_agent_id.is_empty()
            || !child.moved_to.is_empty()
            || child.agent_id.is_empty()
            || child.conversation_id.is_empty()
            || child.agent_id == source.agent_id
            || !matches!(by_id.get(child.agent_id.as_str()), Some(Some(_)))
        {
            continue;
        }
        let Some(Some(parent)) = by_id.get(source.agent_id.as_str()) else {
            continue;
        };
        if !source.refers_to(parent) || parent.session == child.session {
            continue;
        }
        out.entry(child.session.clone())
            .or_default()
            .push(parent.session.clone());
        out.entry(parent.session.clone())
            .or_default()
            .push(child.session.clone());
    }
    for agent in agents {
        if let Some(links) = out.get_mut(&agent.session) {
            let parent = agent
                .branch_from
                .as_ref()
                .and_then(|source| by_id.get(source.agent_id.as_str()).copied().flatten());
            links.sort_unstable_by(|a, b| {
                let order = |s: &String| !parent.is_some_and(|p| p.session == *s);
                order(a).cmp(&order(b)).then_with(|| a.cmp(b))
            });
            links.dedup();
        }
    }
    out
}

impl Roster {
    /// Read the exact parent and the number of independent children
    /// without cloning the list of siblings on every sidebar refresh.
    /// A helper relationship alone never contributes to either value.
    pub fn branch_summary(&self, session: &str) -> (Option<&Agent>, usize) {
        let Some(links) = self.branch_index.get_or_init(|| index(self.agents())).get(session) else {
            return (None, 0);
        };
        let parent = self.find(session).and_then(|a| a.branch_from.as_ref())
            .and_then(|origin| links.first().and_then(|s| self.find(s)).filter(|a| origin.refers_to(a)));
        (parent, links.len() - usize::from(parent.is_some()))
    }

    /// Parent first, then independent child conversations on this Host.
    pub fn branch_links(&self, session: &str) -> Vec<&Agent> {
        self.branch_index
            .get_or_init(|| index(self.agents()))
            .get(session)
            .into_iter()
            .flatten()
            .filter_map(|s| self.find(s))
            .collect()
    }
}
