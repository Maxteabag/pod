//! Shared real Pod-agent runner for Host-managed janitors (`is_janitor: true`).
//!
//! Instead of single-shot tool-less completions with hardcoded weak models, each janitor
//! runs as a real Pod agent with full tool access, on the Janitor Defaults of its tier
//! (`GET/PATCH /janitors/defaults`) unless an explicit per-janitor override is set.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin, Outcome};

use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
use crate::fleet::{Amend, JanitorSeed, Member};

/// Maximum time to wait for a single janitor trigger turn before recording a timeout.
const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Poll interval while waiting for the janitor turn to finish.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Identity of a Host-managed real Pod-agent janitor.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JanitorIdentity {
    pub agent_id: &'static str,
    pub session: &'static str,
    pub persona: &'static str,
    pub trigger_prefix: &'static str,
    /// Which of the Janitor Defaults it follows.
    pub tier: Tier,
    /// How many tokens its tool's session may hold before the next trigger begins a new one
    /// (`0`: each trigger has its own). Every trigger states its instructions and its evidence
    /// whole, and a session kept for all of them is read again by every call of every run.
    pub session_tokens: u64,
}

/// For a janitor that looks things up with its tools: what it found out is worth keeping for
/// the next triggers, up to here. Over the 2,211 runs of 21-25 Dec 2026, about 100,000 was
/// where the least was read in all: below it a new session looks the same things up again,
/// above it each call costs more than that.
pub(crate) const KEEPS_WHAT_IT_FOUND: u64 = 100_000;
/// For a janitor that judges what its trigger holds and calls no tools.
pub(crate) const EACH_BY_ITSELF: u64 = 0;

/// Receipt returned after a janitor trigger turn completes or fails.
pub(crate) struct RunReceipt {
    pub outcome: &'static str,
    pub tokens: Option<u64>,
    pub latency_ms: u64,
    pub reason: Option<String>,
    pub reply_text: Option<String>,
}

/// Ensures the real Pod janitor agent exists in the fleet and has its backend/model/effort
/// synced with `(override_backend, override_model, override_effort)` layered over the
/// Janitor Defaults of its tier.
pub(crate) async fn ensure_agent(
    app: &App,
    identity: JanitorIdentity,
    override_backend: &str,
    override_model: &str,
    override_effort: &str,
) -> Result<Arc<Member>, String> {
    let resolved = janitor_defaults::resolve(
        app,
        identity.tier,
        override_backend,
        override_model,
        override_effort,
    );
    if let Some(member) = find_agent(app, identity) {
        let needs_backend = member.record.backend != resolved.backend;
        let needs_tune =
            member.record.model != resolved.model || member.record.effort != resolved.effort;
        if needs_backend || needs_tune {
            janitor_defaults::remember(app, &member.record, identity.tier).await;
        }
        if needs_backend
            && super::routes::tool_can_change(app, &member.record.agent_id)
            && let Err(err) = app
                .fleet
                .amend_any(
                    member.record.agent_id.clone(),
                    Amend::Tool(resolved.backend.clone()),
                )
                .await
        {
            eprintln!(
                "clarp-host: janitor {} tool amend failed: {err:?}",
                identity.session
            );
        }
        if needs_tune || needs_backend {
            if let Err(err) = app
                .fleet
                .amend_any(
                    member.record.agent_id.clone(),
                    Amend::Tune {
                        model: Some(resolved.model.clone()),
                        effort: Some(resolved.effort.clone()),
                    },
                )
                .await
            {
                eprintln!(
                    "clarp-host: janitor {} tune amend failed: {err:?}",
                    identity.session
                );
            }
            if let Some(updated) = find_agent(app, identity) {
                return Ok(updated);
            }
        }
        return Ok(member);
    }

    let seed = JanitorSeed {
        agent_id: Some(identity.agent_id.to_string()),
        session: identity.session.to_string(),
        persona: identity.persona.to_string(),
        model: resolved.model,
        backend: resolved.backend,
        cwd: String::new(),
        effort: resolved.effort,
    };
    match app.fleet.make_janitor(seed).await {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => {
            if let Some(member) = find_agent(app, identity) {
                return Ok(member);
            }
            return Err(format!("{}_create_failed", identity.trigger_prefix));
        }
        Err(why) => {
            return Err(format!(
                "{}_unavailable: {}",
                identity.trigger_prefix, why.0
            ));
        }
    }
    find_agent(app, identity)
        .ok_or_else(|| format!("{}_missing_after_create", identity.trigger_prefix))
}

fn find_agent(app: &App, identity: JanitorIdentity) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    directory
        .janitor(identity.agent_id)
        .or_else(|| directory.janitor(identity.session))
        .cloned()
}

/// Dispatches a trigger turn to a real Pod-agent janitor and waits for it to settle.
pub(crate) async fn run_trigger(
    app: &App,
    identity: JanitorIdentity,
    trigger_kind: &str,
    prompt: String,
    override_backend: &str,
    override_model: &str,
    override_effort: &str,
) -> RunReceipt {
    let start = Instant::now();
    let member = match ensure_agent(
        app,
        identity,
        override_backend,
        override_model,
        override_effort,
    )
    .await
    {
        Ok(member) => member,
        Err(reason) => {
            return RunReceipt {
                outcome: "error",
                tokens: Some(0),
                latency_ms: elapsed_ms(start),
                reason: Some(reason),
                reply_text: None,
            };
        }
    };

    let run_id = format!(
        "{}-{trigger_kind}-{}",
        identity.trigger_prefix,
        crate::ids::hex(6)
    );
    let (id, marked) = Message::filed(&run_id);
    let message = Message {
        id,
        marked,
        unminted: true,
        text: prompt,
        origin: Origin::Trigger {
            name: format!("{}-{trigger_kind}", identity.trigger_prefix),
        },
        trace_id: Some(run_id.clone()),
        afresh_above: Some(identity.session_tokens),
        ..Message::default()
    };

    if let Err(why) = member.agent.send(message, Admission::Background).await {
        return RunReceipt {
            outcome: "error",
            tokens: Some(0),
            latency_ms: elapsed_ms(start),
            reason: Some(format!("dispatch_failed: {}", why.0)),
            reply_text: None,
        };
    }

    let deadline = Instant::now() + TURN_TIMEOUT;
    loop {
        if let Some((turn_id, mut receipt)) = check_finished(&member, &run_id, start) {
            if receipt.outcome == "completed" {
                receipt.reply_text = fetch_turn_reply(&member, turn_id).await;
            }
            return receipt;
        }
        if Instant::now() >= deadline {
            return RunReceipt {
                outcome: "error",
                tokens: None,
                latency_ms: elapsed_ms(start),
                reason: Some("turn_timeout".to_string()),
                reply_text: None,
            };
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

async fn fetch_turn_reply(member: &Member, turn_id: u64) -> Option<String> {
    let page = member
        .agent
        .tail(16, clarp_actor::conversation::Which::All)
        .await
        .ok()?;
    page.entries.iter().rev().find_map(|entry| {
        if entry.live || entry.commentary {
            return None;
        }
        match &entry.entry {
            clarp_kernel::conversation::Entry::Reply(r) if r.turn == turn_id => {
                Some(r.text.clone())
            }
            _ => None,
        }
    })
}

fn check_finished(member: &Member, run_id: &str, start: Instant) -> Option<(u64, RunReceipt)> {
    let view = member.agent.view();
    if let Some(live) = view
        .status
        .live
        .as_ref()
        .filter(|live| live.trace_id.as_deref() == Some(run_id))
    {
        if live.parked.is_some() {
            return Some((
                live.turn.0,
                RunReceipt {
                    outcome: "error",
                    tokens: Some(0),
                    latency_ms: elapsed_ms(start),
                    reason: Some("turn_parked".to_string()),
                    reply_text: None,
                },
            ));
        }
        return None;
    }
    let Some(end) = view
        .ended
        .as_ref()
        .filter(|end| end.trace_id.as_deref() == Some(run_id) && end.replaced_by.is_none())
    else {
        let idle = view.status.live.is_none()
            && view.status.waiting.is_empty()
            && view.status.queue_depth == 0;
        if idle && start.elapsed() >= Duration::from_millis(500) {
            return Some((
                0,
                RunReceipt {
                    outcome: "error",
                    tokens: Some(0),
                    latency_ms: elapsed_ms(start),
                    reason: Some("turn_missing_or_failed".to_string()),
                    reply_text: None,
                },
            ));
        }
        return None;
    };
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
    Some((
        end.turn,
        RunReceipt {
            outcome,
            tokens,
            latency_ms: elapsed_ms(start),
            reason,
            reply_text: None,
        },
    ))
}

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}
