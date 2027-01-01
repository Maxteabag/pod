//! Which model thinks along with an agent.
//!
//! It is shown the agent's conversation and files, so whose model it is matters more than how good
//! it is. Use the Fast default, except where the agent may use only its own provider.
use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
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

const SWITCHED_OFF: &str = "the Fast default cannot be held to reading";

/// Whether this tool can be shown an agent's words with nothing to act with.
fn reads_only(tool: &str) -> bool {
    clarp_backend::by_id(tool).is_some_and(|tool| tool.reads_only().is_some())
}

/// The model for this agent, or why it has none. The Fast default is resolved only for ordinary agents.
pub(super) fn choose(
    record: &AgentRecord,
    fast: impl FnOnce() -> Option<ArbiterRuntime>,
) -> Result<Helper, String> {
    let own = clarp_backend::canonical_id(record.backend.trim());
    // A binding that cannot be used is no reason to go anywhere else.
    let binding = record.binding()?;
    if (record.bound() || !record.speaks_to_cloud()) && reads_only(own) {
        return Ok(Helper {
            backend: own.to_owned(),
            model: named_value(record.model.clone()),
            effort: named_value(record.effort.clone()),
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
    } = fast()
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

fn named_value(value: String) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}

/// The model that thinks along with this agent now, or why none does.
pub(crate) fn of(app: &App, record: &AgentRecord) -> Result<Helper, String> {
    permitted(app)?;
    if record.org_id.is_some() {
        return Err("an organization decides what models are shown to this agent".to_owned());
    }
    choose(record, || {
        let fast = janitor_defaults::resolve(app, Tier::Fast, "", "", "");
        Some(ArbiterRuntime {
            backend: fast.backend,
            model: named_value(fast.model),
            effort: named_value(fast.effort),
        })
    })
}
