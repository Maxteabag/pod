//! Which model thinks along with an agent.
//!
//! It is shown the agent's conversation and files, so whose model it is matters more than how good
//! it is. The agent's own comes first. The owner's Live Agent stands in only where that one cannot
//! be held to reading, and never for an agent whose words are kept to one provider.
use crate::edge::App;
use crate::fleet::{AgentBinding, AgentRecord};
use crate::voice::barge_in_arbiter::ArbiterRuntime;

/// A model that may think along with one agent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Helper {
    pub backend: String,
    /// Where nothing is named, it is the tool's own choice, as in the agent's turns.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The provider of its own that the agent is bound to.
    pub binding: Option<AgentBinding>,
}

const SWITCHED_OFF: &str = "the agent's own tool cannot be held to reading, and there is no Live \
                            Agent model on this Host that can";

/// Whether this tool can be shown an agent's words with nothing to act with.
fn reads_only(tool: &str) -> bool {
    clarp_backend::by_id(tool).is_some_and(|tool| tool.reads_only().is_some())
}

/// The model for this agent, or why it has none. `stands_in` is the owner's Live Agent.
pub(super) fn choose(
    record: &AgentRecord,
    stands_in: impl FnOnce() -> Option<ArbiterRuntime>,
) -> Result<Helper, String> {
    let named = |value: &str| Some(value.trim().to_owned()).filter(|value| !value.is_empty());
    let own = clarp_backend::canonical_id(record.backend.trim());
    // A binding that cannot be used is no reason to go anywhere else.
    let binding = record.binding()?;
    if reads_only(own) {
        return Ok(Helper {
            backend: own.to_owned(),
            model: named(&record.model),
            effort: named(&record.effort),
            binding,
        });
    }
    if record.bound() || !record.speaks_to_cloud() {
        return Err("what is said with this agent goes to no other provider".to_owned());
    }
    if own == clarp_backend::gateway::ID {
        return Err("what is said through the gateway goes to no other provider".to_owned());
    }
    let ArbiterRuntime {
        backend,
        model,
        effort,
    } = stands_in()
        .filter(|runtime| reads_only(&runtime.backend))
        .ok_or(SWITCHED_OFF)?;
    Ok(Helper {
        backend,
        model,
        effort,
        binding: None,
    })
}

/// Whether any model may think along on this Host.
pub(super) fn permitted(app: &App) -> Result<(), String> {
    // An organization's rules for what a model is shown are kept by the agents' turns alone.
    let managed = crate::features::package_control::managed(app) || app.org_mcp_active();
    if managed || crate::config::EffectiveGateway::for_app(app).profiles_only() {
        return Err("an organization decides what models are shown on this Host".to_owned());
    }
    Ok(())
}

/// The model that thinks along with this agent now, or why none does.
pub(crate) fn of(app: &App, record: &AgentRecord) -> Result<Helper, String> {
    permitted(app)?;
    if record.org_id.is_some() {
        return Err("an organization decides what models are shown to this agent".to_owned());
    }
    choose(record, || {
        crate::features::recordings::live_agent_runtime(app)
    })
}
