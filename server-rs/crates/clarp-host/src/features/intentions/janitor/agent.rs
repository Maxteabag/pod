//! Real Pod-agent runner for the Intentions Janitor (`clarp-intentions-janitor`).
//!
//! Instead of tool-less single-shot JSON completions with hard-coded Rust vetoes,
//! the Intentions Janitor runs as a genuine Pod agent (`is_janitor: true`) with full
//! tool access (shell, git, filesystem, `pod-admin intention ...`, `pod-admin search`,
//! `pod-admin sessions`, `pod-status-fork`, and `pod-sub-agent`) driven by triggers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin, Outcome};

use crate::edge::App;
use crate::fleet::{Amend, JanitorSeed, Member};

/// Stable deterministic agent ID for the Host's Intentions Janitor agent.
pub(super) const AGENT_ID: &str = "b8f4e2a1-7c3d-5e9f-a1b2-c3d4e5f60789";
/// Stable session slug for the Host's Intentions Janitor agent.
pub(super) const SESSION: &str = "clarp-intentions-janitor";
/// Display name for the Host's Intentions Janitor agent.
const PERSONA: &str = "Intentions Janitor";
/// Default Claude model for the Intentions Janitor when the owner has not overridden it.
const DEFAULT_CLAUDE_MODEL: &str = "haiku";
/// Maximum time to wait for a single janitor trigger turn before recording a timeout.
const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Poll interval while waiting for the janitor turn to finish.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

pub(super) struct RunReceipt {
    pub outcome: &'static str,
    pub tokens: Option<u64>,
    pub latency_ms: u64,
    pub reason: Option<String>,
}

fn resolve_backend() -> String {
    if let Ok(explicit) = std::env::var("POD_INTENTIONS_JANITOR_BACKEND") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && clarp_backend::by_id(trimmed).is_some() {
            return clarp_backend::canonical_id(trimmed).to_string();
        }
    }
    if std::env::var_os("CLARP_CLAUDE_PROGRAM").is_some()
        && clarp_backend::by_id("claude").is_some()
    {
        return "claude".to_string();
    }
    if std::env::var_os("CLARP_CODEX_PROGRAM").is_some() && clarp_backend::by_id("codex").is_some()
    {
        return "codex".to_string();
    }
    if clarp_backend::by_id("claude").is_some() {
        return "claude".to_string();
    }
    if clarp_backend::by_id(clarp_janitors::OWN_TOOL).is_some() {
        return clarp_janitors::OWN_TOOL.to_string();
    }
    "claude".to_string()
}

fn default_model_for(backend: &str, model_override: &str) -> String {
    let trimmed = model_override.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if backend == "claude" {
        DEFAULT_CLAUDE_MODEL.to_string()
    } else {
        String::new()
    }
}

/// Ensures the real Pod janitor agent (`clarp-intentions-janitor`, `is_janitor: true`)
/// exists in the fleet and returns its handle.
pub(super) async fn ensure_agent(app: &App, model_override: &str) -> Result<Arc<Member>, String> {
    let model = model_override.trim();
    if let Some(member) = find_agent(app) {
        let desired = default_model_for(&member.record.backend, model);
        if !desired.is_empty() && member.record.model != desired {
            let _ = app
                .fleet
                .amend_any(
                    member.record.agent_id.clone(),
                    Amend::Tune {
                        model: Some(desired),
                        effort: None,
                    },
                )
                .await;
            if let Some(updated) = find_agent(app) {
                return Ok(updated);
            }
        }
        return Ok(member);
    }

    let backend = resolve_backend();
    let seed = JanitorSeed {
        agent_id: Some(AGENT_ID.to_string()),
        session: SESSION.to_string(),
        persona: PERSONA.to_string(),
        model: default_model_for(&backend, model),
        backend,
        cwd: String::new(),
        effort: String::new(),
    };
    match app.fleet.make_janitor(seed).await {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => {
            // Another trigger may have raced to create the same janitor identity.
            if let Some(member) = find_agent(app) {
                return Ok(member);
            }
            return Err("intentions_janitor_create_failed".to_string());
        }
        Err(why) => return Err(format!("intentions_janitor_unavailable: {}", why.0)),
    }
    find_agent(app).ok_or_else(|| "intentions_janitor_missing_after_create".to_string())
}

fn find_agent(app: &App) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    directory
        .janitor(AGENT_ID)
        .or_else(|| directory.janitor(SESSION))
        .cloned()
}

/// Dispatches a trigger turn to the real Pod-Agent Intentions Janitor and waits for it
/// to settle so run telemetry can be recorded in `janitor_runs`.
pub(super) async fn run_trigger(
    app: &App,
    trigger_kind: &str,
    prompt: String,
    model_override: &str,
) -> RunReceipt {
    let start = Instant::now();
    let member = match ensure_agent(app, model_override).await {
        Ok(member) => member,
        Err(reason) => {
            return RunReceipt {
                outcome: "error",
                tokens: Some(0),
                latency_ms: elapsed_ms(start),
                reason: Some(reason),
            };
        }
    };

    let run_id = format!("intentions-{trigger_kind}-{}", crate::ids::hex(6));
    let (id, marked) = Message::filed(&run_id);
    let message = Message {
        id,
        marked,
        unminted: true,
        text: prompt,
        origin: Origin::Trigger {
            name: format!("intentions-{trigger_kind}"),
        },
        trace_id: Some(run_id.clone()),
        ..Message::default()
    };

    if let Err(why) = member.agent.send(message, Admission::Background).await {
        return RunReceipt {
            outcome: "error",
            tokens: Some(0),
            latency_ms: elapsed_ms(start),
            reason: Some(format!("dispatch_failed: {}", why.0)),
        };
    }

    let deadline = Instant::now() + TURN_TIMEOUT;
    loop {
        if let Some(receipt) = check_finished(&member, &run_id, start) {
            return receipt;
        }
        if Instant::now() >= deadline {
            return RunReceipt {
                outcome: "error",
                tokens: None,
                latency_ms: elapsed_ms(start),
                reason: Some("turn_timeout".to_string()),
            };
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn check_finished(member: &Member, run_id: &str, start: Instant) -> Option<RunReceipt> {
    let view = member.agent.view();
    if view
        .status
        .live
        .as_ref()
        .is_some_and(|live| live.trace_id.as_deref() == Some(run_id))
    {
        return None;
    }
    let end = view
        .ended
        .as_ref()
        .filter(|end| end.trace_id.as_deref() == Some(run_id) && end.replaced_by.is_none())?;
    let tokens = match (end.tokens_in, end.tokens_out) {
        (Some(i), Some(o)) => Some(i.saturating_add(o)),
        (Some(i), None) => Some(i),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    };
    let last_outcome = view
        .status
        .last
        .as_ref()
        .filter(|last| last.id.0 == end.turn)
        .map(|last| &last.outcome);
    let (outcome, reason) = match last_outcome {
        Some(Outcome::Completed) => ("completed", None),
        Some(Outcome::Failed { reason, .. }) => ("error", Some(reason.clone())),
        Some(Outcome::Interrupted { reason }) => ("error", Some(reason.clone())),
        Some(Outcome::Stopped { by, .. }) => ("error", Some(format!("stopped_by:{by}"))),
        Some(Outcome::Replaced { .. } | Outcome::Withdrawn { .. }) => {
            ("skipped", Some("superseded".to_string()))
        }
        None => {
            if end.status == "done" || end.status == "completed" {
                ("completed", None)
            } else {
                ("error", Some(end.status.clone()))
            }
        }
    };
    Some(RunReceipt {
        outcome,
        tokens,
        latency_ms: elapsed_ms(start),
        reason,
    })
}

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}
