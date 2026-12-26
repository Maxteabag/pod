//! Real Pod-agent runner for the Intentions Janitor (`clarp-intentions-janitor`).
//!
//! Delegates to the Host's shared [`crate::janitors::agent_runner`] so the Intentions
//! Janitor follows the Fast tier of the Janitor Defaults (`/janitors/defaults`) unless
//! an explicit per-janitor model override is set.

use crate::edge::App;
use crate::features::janitor_defaults::Tier;
use crate::janitors::agent_runner::{self, JanitorIdentity};

pub(super) use agent_runner::RunReceipt;

/// Stable deterministic identity for the Host's Intentions Janitor agent.
pub(super) const IDENTITY: JanitorIdentity = JanitorIdentity {
    agent_id: "b8f4e2a1-7c3d-5e9f-a1b2-c3d4e5f60789",
    session: "clarp-intentions-janitor",
    persona: "Intentions Janitor",
    trigger_prefix: "intentions",
    tier: Tier::Fast,
    session_tokens: agent_runner::KEEPS_WHAT_IT_FOUND,
};

/// Dispatches a trigger turn to the real Pod-Agent Intentions Janitor and waits for it
/// to settle so run telemetry can be recorded in `janitor_runs`.
pub(super) async fn run_trigger(
    app: &App,
    trigger_kind: &str,
    prompt: String,
    model_override: &str,
) -> RunReceipt {
    agent_runner::run_trigger(app, IDENTITY, trigger_kind, prompt, "", model_override, "").await
}
