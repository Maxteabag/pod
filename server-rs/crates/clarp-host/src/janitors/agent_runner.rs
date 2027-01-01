//! Shared real Pod-agent runner for Host-managed janitors (`is_janitor: true`).
//!
//! Instead of single-shot tool-less completions with hardcoded weak models, each janitor
//! runs as a real Pod agent with full tool access, on the Janitor Defaults of its tier
//! (`GET/PATCH /janitors/defaults`) unless an explicit per-janitor override is set.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin, Outcome};
use tokio::sync::watch;

use crate::agent::View;
use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
use crate::fleet::{JanitorSeed, Member};

/// Maximum time to wait for a single janitor trigger turn before recording a timeout.
const TURN_TIMEOUT: Duration =
    Duration::from_millis(clarp_kernel::janitors::demand::TURN_WITHIN_MS as u64);
/// Why a run failed whose turn waits for an account, or for its tool to be reached again.
const PARKED: &str = "turn_parked";
/// Why a run failed whose turn neither waits nor runs, and left no end to be found.
const MISSING: &str = "turn_missing_or_failed";
/// How long the views a turn publishes in one breath are waited for before they are looked at.
const VIEWS_BATCHED_FOR: Duration = Duration::from_millis(100);
/// How long a message that no turn has taken is given before it counts as missing.
const TAKEN_WITHIN: Duration = Duration::from_millis(500);
/// How often a turn is looked at whose agent says nothing.
const LOOKED_AT_LEAST_EVERY: Duration = Duration::from_secs(5);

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
    let resolved = janitor_defaults::for_job(
        app,
        janitor_defaults::Job::Agent,
        identity.tier,
        override_backend,
        override_model,
        override_effort,
    )
    .await?;
    if let Some(member) = find_agent(app, identity) {
        let record = &member.record;
        let there = (&record.backend, &record.model, &record.effort);
        if there == (&resolved.backend, &resolved.model, &resolved.effort) {
            return Ok(member);
        }
        janitor_defaults::remember(app, record, identity.tier).await;
        super::put_on(app, &member, &resolved)
            .await
            .map_err(|why| {
                format!(
                    "Could not put {} on {}: {}",
                    identity.session, resolved.backend, why.0
                )
            })?;
        let updated = find_agent(app, identity).ok_or("Janitor is no longer available")?;
        if updated.record.backend != resolved.backend {
            return Err(format!(
                "Janitor is busy and has not switched to {}",
                resolved.backend
            ));
        }
        return Ok(updated);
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

/// Dispatches a trigger turn to a real Pod-agent janitor and waits for it to settle. A turn that
/// is not waited for any longer (it is parked, or takes too long) is taken back: its answer would
/// reach nobody, and it would run all the same, before the turns of the triggers after it.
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
    let mut views = member.agent.views();
    loop {
        views.mark_unchanged();
        if let Some((turn_id, mut receipt)) = check_finished(&member, &run_id, start) {
            if receipt.reason.as_deref() == Some(MISSING)
                && let Some(ended) = ended_before(&member, &run_id, start).await
            {
                return ended;
            }
            if receipt.outcome == "completed" {
                receipt.reply_text = fetch_turn_reply(&member, turn_id).await;
            }
            if receipt.reason.as_deref() == Some(PARKED) {
                super::runner::take_back(app, identity.agent_id, &run_id).await;
            }
            return receipt;
        }
        if Instant::now() >= deadline {
            super::runner::take_back(app, identity.agent_id, &run_id).await;
            return RunReceipt {
                outcome: "error",
                tokens: None,
                latency_ms: elapsed_ms(start),
                reason: Some("turn_timeout".to_string()),
                reply_text: None,
            };
        }
        next_word(&mut views, start, deadline).await;
    }
}

/// Waits until the agent published another view, or until it is time to look without one: a
/// message no turn took says so with time alone.
async fn next_word(views: &mut watch::Receiver<Arc<View>>, start: Instant, deadline: Instant) {
    let untaken = TAKEN_WITHIN.saturating_sub(start.elapsed());
    let most = if untaken.is_zero() {
        LOOKED_AT_LEAST_EVERY
    } else {
        untaken
    };
    let most = most.min(deadline.saturating_duration_since(Instant::now()));
    let moved = tokio::time::timeout(most, views.changed()).await;
    if let Ok(moved) = moved {
        // Without its agent's thread a view never moves again.
        let wait = if moved.is_ok() {
            VIEWS_BATCHED_FOR
        } else {
            TAKEN_WITHIN
        };
        tokio::time::sleep(wait).await;
    }
}

/// The receipt of a run whose end is no longer the janitor's newest: another of its turns ended
/// between two looks. Its conversation still says how it ended, and not what it used.
async fn ended_before(member: &Member, run_id: &str, start: Instant) -> Option<RunReceipt> {
    let fate = member.agent.fate(Message::filed(run_id).0).await.ok()?;
    let clarp_actor::TurnFate::Ended { status, text, .. } = fate else {
        return None;
    };
    let (outcome, reason, reply_text) = match status.as_str() {
        "completed" => ("completed", None, Some(text)),
        "replaced" => ("skipped", Some("superseded".to_string()), None),
        _ if text.is_empty() => ("error", Some(status), None),
        _ => ("error", Some(text), None),
    };
    Some(RunReceipt {
        outcome,
        tokens: None,
        latency_ms: elapsed_ms(start),
        reason,
        reply_text,
    })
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
                    // Its first try may have used some: how many is not known here.
                    tokens: None,
                    latency_ms: elapsed_ms(start),
                    reason: Some(PARKED.to_string()),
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
        if idle && start.elapsed() >= TAKEN_WITHIN {
            return Some((
                0,
                RunReceipt {
                    outcome: "error",
                    tokens: Some(0),
                    latency_ms: elapsed_ms(start),
                    reason: Some(MISSING.to_string()),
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod wait_tests {
    use super::*;

    #[tokio::test]
    async fn a_turn_is_looked_at_when_its_agent_says_something_and_seldom_when_it_does_not() {
        let place = crate::unkept::at_the_port::place("janitor-turn-wait");
        let app = place.app().await;
        let made = app
            .fleet
            .create(clarp_protocol::requests::CreateAgentRequest {
                name: "Quiet".into(),
                backend: Some("scripted".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .unwrap();
        let view = app.member(&made.session).unwrap().agent.view();
        let (say, mut views) = watch::channel(view.clone());
        let long_ago = Instant::now().checked_sub(TAKEN_WITHIN).unwrap();
        let deadline = Instant::now() + TURN_TIMEOUT;

        // Silence: one look in all of that time, where there were ten a second.
        let began = Instant::now();
        let quiet = next_word(&mut views, long_ago, deadline);
        let quiet = tokio::time::timeout(Duration::from_millis(1_200), quiet).await;
        assert!(quiet.is_err(), "looked after {:?}", began.elapsed());

        // Another view: looked at within a moment, and that view is there to be read.
        say.send_replace(view.clone());
        say.send_replace(view.clone());
        let word = next_word(&mut views, long_ago, deadline);
        tokio::time::timeout(Duration::from_secs(1), word)
            .await
            .unwrap();
        views.mark_unchanged();

        // A message no turn took yet is looked at when it counts as missing.
        let sent = Instant::now();
        next_word(&mut views, sent, deadline).await;
        assert!(sent.elapsed() >= TAKEN_WITHIN);

        // An agent whose thread is gone is not asked without end.
        drop(say);
        let began = Instant::now();
        next_word(&mut views, long_ago, deadline).await;
        assert!(began.elapsed() >= TAKEN_WITHIN);
    }
}
