//! Reader identity, bound-agent and cross-organization access policy, and refusal wording.

use serde::{Deserialize, Serialize};

/// The error code returned when a read of a withheld agent's words is refused.
pub const REFUSED: &str = "bound_conversation";

/// The error code returned when a request would cross the line between two organizations, or
/// between an organization and the owner's own agents.
pub const OTHER_ORG: &str = "other_organization";

/// The exit code an agent tool returns when reading a withheld agent's words (`EX_NOPERM`).
pub const TOOL_REFUSED: i32 = 77;

/// Refusal message for routes whose responses cannot be JSON-redacted while an agent is withheld.
pub const OWNER_ONLY_MESSAGE: &str = "Only the owner reads this while this computer has an agent bound to a model \
        provider of its own, or working for another organization, whose words are not yours to read.";

/// Who is reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reader {
    /// The owner: paired devices, and the administrator without an agent's turn.
    Owner,
    /// An agent, by its turn: its id, the tool kind, home, and provider it is bound to
    /// (empty strings when unbound), the organization it works for (`None`: the owner's own),
    /// and whether the owner lets agents of that organization reach the owner's own things.
    Agent {
        agent_id: String,
        kind: String,
        home: String,
        provider: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        org_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reaches_owner: bool,
    },
    /// An agent's tool or script that cannot say whose turn it is.
    Unknown,
    /// Another Host.
    Elsewhere,
}

/// Trait implemented by host/domain agent record types to project into [`AgentPrivacy`].
pub trait AsAgentPrivacy {
    fn as_agent_privacy(&self) -> AgentPrivacy<'_>;
}

impl AsAgentPrivacy for AgentPrivacy<'_> {
    fn as_agent_privacy(&self) -> AgentPrivacy<'_> {
        *self
    }
}

impl Reader {
    /// Constructs a `Reader::Agent` from any [`AsAgentPrivacy`] implementor.
    pub fn agent(record: &impl AsAgentPrivacy) -> Self {
        Self::from_agent(&record.as_agent_privacy())
    }

    /// Constructs a `Reader::Agent` from a pure [`AgentPrivacy`] projection.
    pub fn from_agent(agent: &AgentPrivacy<'_>) -> Self {
        Self::Agent {
            agent_id: agent.agent_id.to_string(),
            kind: agent.kind.to_string(),
            home: agent.home.to_string(),
            provider: agent.provider.to_string(),
            org_id: agent.org_id.map(str::to_string),
            reaches_owner: false,
        }
    }

    /// Marks an organization's agent as allowed to reach the owner's own resources named by
    /// `org_agents_reach_owner` (personal agents, location, calendar, recordings, and personal
    /// connected accounts). Has no effect on other reader kinds or personal agents.
    #[must_use]
    pub fn with_reaches_owner(mut self, reaches: bool) -> Self {
        if let Self::Agent {
            org_id: Some(_),
            reaches_owner,
            ..
        } = &mut self
        {
            *reaches_owner = reaches;
        }
        self
    }

    /// Whether this reader may reach the owner's own things: the owner, a personal agent, or an
    /// organization's agent whose owner enabled `org_agents_reach_owner`.
    pub fn reaches_owner(&self) -> bool {
        matches!(
            self,
            Self::Owner
                | Self::Agent { org_id: None, .. }
                | Self::Agent {
                    org_id: Some(_),
                    reaches_owner: true,
                    ..
                }
        )
    }

    /// Whether this reader is an organization's agent that is kept from the owner's own things.
    pub fn kept_from_owner(&self) -> bool {
        matches!(
            self,
            Self::Agent {
                org_id: Some(_),
                reaches_owner: false,
                ..
            }
        )
    }

    /// The agent's id, when the reader is an agent.
    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Agent { agent_id, .. } => Some(agent_id),
            _ => None,
        }
    }

    /// The organization the reader works for, when it is an agent that works for one.
    pub fn org_id(&self) -> Option<&str> {
        match self {
            Self::Agent { org_id, .. } => org_id.as_deref(),
            _ => None,
        }
    }
}

/// Pure read-only projection of an agent's privacy-relevant identity fields.
#[derive(Debug, Clone, Copy)]
pub struct AgentPrivacy<'a> {
    pub agent_id: &'a str,
    pub session: &'a str,
    pub persona: &'a str,
    pub bound: bool,
    pub kind: &'a str,
    pub home: &'a str,
    pub provider: &'a str,
    /// The organization it works for; `None` for the owner's own agent.
    pub org_id: Option<&'a str>,
    pub readers: &'a [String],
}

/// Whether nothing between organizations keeps `reader` from `agent`: both work for the same
/// one, or both are the owner's own.
///
/// The owner may let an agent of their own in to an organization's (`readers`). Between two
/// organizations, and from an organization's agent to the owner's own, no list opens the way.
/// Whoever cannot say who they are is kept from every organization's agents.
fn same_side(reader: &Reader, agent: &AgentPrivacy<'_>) -> bool {
    match reader {
        Reader::Owner => true,
        Reader::Agent {
            agent_id,
            org_id,
            reaches_owner,
            ..
        } => {
            org_id.as_deref() == agent.org_id
                || agent_id.as_str() == agent.agent_id
                || (*reaches_owner && agent.org_id.is_none())
                || (org_id.is_none() && agent.readers.iter().any(|allowed| allowed == agent_id))
        }
        Reader::Unknown | Reader::Elsewhere => agent.org_id.is_none(),
    }
}

/// Whether `reader` may write to `agent`: prompt it, hand it work, answer for it. A binding to a
/// provider of its own restricts who reads an agent, not who writes to it.
pub fn may_prompt(reader: &Reader, agent: &AgentPrivacy<'_>) -> bool {
    same_side(reader, agent)
}

/// Whether the owner's word can let `reader` in to `agent` at all: an agent of their own in to an
/// organization's, and any to one that works for the same.
pub fn may_be_let_in(reader: &AgentPrivacy<'_>, agent: &AgentPrivacy<'_>) -> bool {
    reader.org_id.is_none() || reader.org_id == agent.org_id
}

/// The single check: whether `reader` may read what `agent` says.
pub fn may_read(reader: &Reader, agent: &AgentPrivacy<'_>) -> bool {
    same_side(reader, agent) && binding_lets_read(reader, agent)
}

fn binding_lets_read(reader: &Reader, agent: &AgentPrivacy<'_>) -> bool {
    if !agent.bound {
        return true;
    }
    match reader {
        Reader::Owner => true,
        Reader::Agent {
            agent_id,
            kind,
            home,
            provider,
            ..
        } => {
            agent_id.as_str() == agent.agent_id
                || (!agent.home.is_empty()
                    && !agent.provider.is_empty()
                    && kind.as_str() == agent.kind
                    && home.as_str() == agent.home
                    && provider.as_str() == agent.provider)
                || agent.readers.iter().any(|allowed| allowed == agent_id)
        }
        Reader::Unknown | Reader::Elsewhere => false,
    }
}

/// Whether every reader who may read `maker` may also read `helper`.
/// Only then may helper details appear inline in its maker's snapshot/roster line.
pub fn read_with(helper: &AgentPrivacy<'_>, maker: &AgentPrivacy<'_>) -> bool {
    let let_in_too = || {
        maker
            .readers
            .iter()
            .all(|reader| reader.as_str() == helper.agent_id || helper.readers.contains(reader))
    };
    if helper.org_id != maker.org_id || (helper.org_id.is_some() && !let_in_too()) {
        return false;
    }
    if !helper.bound {
        return true;
    }
    maker.bound
        && !helper.home.is_empty()
        && !helper.provider.is_empty()
        && helper.kind == maker.kind
        && helper.home == maker.home
        && helper.provider == maker.provider
        && let_in_too()
}

/// Refusal message text for a withheld agent.
pub fn refusal_words(persona: &str) -> String {
    format!(
        "{persona} is bound to a model provider of its own, and its words are not read by \
         other agents. Its owner can let an agent read it: pod-admin agent provider \
         --session <its session> --reader <the agent>."
    )
}

/// Refusal message text for a request that would cross the line between organizations. It does
/// not name the other organization: that the owner belongs to it is not this reader's to know.
pub fn other_org_words(persona: &str) -> String {
    format!(
        "{persona} does not work for the same organization as you. Agents of different \
         organizations, and an organization's agents and the owner's own, neither read nor \
         write to each other on this computer. The owner can let an agent of their own in to an \
         organization's agent: pod-admin agent provider --session <its session> --reader <the \
         owner's agent>."
    )
}

/// The words of that refusal for [`Reader::Unknown`]: the request may well be the agent's own, and
/// only does not show it.
pub fn turn_not_shown_words(persona: &str) -> String {
    format!(
        "{persona} works for an organization, and this does not show whose turn it comes from. \
         Where it is {persona}'s own, show that with the header X-Clarp-Turn: its value is in \
         CLARP_PROVIDER_TURN, or in the file that CLARP_PROVIDER_TURN_FILE names. Pod's own \
         commands show it by themselves when they run in a turn."
    )
}

/// The words that refuse `reader` what is across the line.
pub fn across_words(reader: &Reader, persona: &str) -> String {
    match reader {
        Reader::Unknown => turn_not_shown_words(persona),
        _ => other_org_words(persona),
    }
}

/// Message replacement when a sender's message reaches a recipient that may not read it.
/// Returns `None` when the recipient is permitted to read the sender.
pub fn withheld_message(sender: &AgentPrivacy<'_>, recipient: &AgentPrivacy<'_>) -> Option<String> {
    let reader = Reader::from_agent(sender);
    withheld_message_from(&reader, sender, recipient)
}

/// Like [`withheld_message`], taking the sender's resolved [`Reader`] so an organization's agent
/// whose owner enabled `org_agents_reach_owner` can deliver its words to the owner's personal
/// agents (while still respecting provider-binding privacy and isolation from other organizations).
pub fn withheld_message_from(
    sender_reader: &Reader,
    sender: &AgentPrivacy<'_>,
    recipient: &AgentPrivacy<'_>,
) -> Option<String> {
    let recipient_reader = Reader::from_agent(recipient);
    if may_read(&recipient_reader, sender) {
        return None;
    }
    if sender_reader.reaches_owner() && sender.org_id.is_some() && recipient.org_id.is_none() {
        if binding_lets_read(&recipient_reader, sender) {
            return None;
        }
        return Some(format!(
            "{} sent you a message. Its words are withheld: it is bound to a model provider of \
             its own, and you are not one of the agents its owner lets read it.",
            sender.persona
        ));
    }
    if !same_side(&recipient_reader, sender) {
        return Some(format!(
            "{} sent you a message. Its words are withheld: you do not work for the same \
             organization.",
            sender.persona
        ));
    }
    Some(format!(
        "{} sent you a message. Its words are withheld: it is bound to a model provider of \
         its own, and you are not one of the agents its owner lets read it.",
        sender.persona
    ))
}

/// Whether a verb of an agent tool reads what an agent wrote (goals, artifacts, stories).
pub fn reads_about(tool: &str, verb: &str) -> bool {
    match tool {
        "pod-goal" | "pod-agent-tasks" | "clarp-goal" | "clarp-agent-tasks" => true,
        "pod-agent-artifacts" | "clarp-agent-artifacts" => matches!(
            verb,
            "list"
                | "wait"
                | "form-events"
                | "history"
                | "report-history"
                | "restore"
                | "publish-version"
                | "attention"
                | "create-ui"
                | "update-ui"
                | "promote-type"
                | "chapters"
        ),
        "pod-story" | "clarp-story" => matches!(verb, "list" | "delete"),
        _ => false,
    }
}
