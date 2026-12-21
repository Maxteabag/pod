//! A schedule written before an owner correction reaches the planner
//! stays a draft, including when the reply is read alone after handoff.
use super::{ActorError, TurnId, owner};
use crate::{casual_check, message_at};
use clarp_kernel::agent::Agent;
use clarp_ports::log::{AgentLog, NewItem};

const LABEL: &str =
    "**Draft** — A time limit was still pending when this schedule was written.\n\n";

fn schedule(text: &str) -> bool {
    if text.starts_with(LABEL) {
        return false;
    }
    let mut fenced = false;
    text.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        if fenced || line.starts_with('>') {
            return false;
        }
        let lower = line.to_ascii_lowercase();
        let words = lower.trim_start_matches(['-', '*', '#', ' ']);
        if [
            "no ",
            "i’ll ",
            "i'll ",
            "we’ll ",
            "we'll ",
            "i haven't ",
            "i haven’t ",
            "there is no ",
        ]
        .iter()
        .any(|s| words.starts_with(s))
        {
            return false;
        }
        let lead = words.split(['.', ':', '!', '?']).next().unwrap_or("");
        matches!(
            lead,
            "schedule" | "timeline" | "rollout" | "plan" | "phases"
        ) || lead.ends_with(" schedule")
            || lead.ends_with(" timeline")
            || ["day ", "week ", "phase ", "month ", "hour "]
                .iter()
                .any(|p| {
                    lead.strip_prefix(p)
                        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
                })
    })
}

/// Only contiguous owner corrections may qualify the active plan. An
/// unrelated queued job is a boundary, as is a withdrawn correction.
pub(crate) fn waiting(log: &dyn AgentLog, agent: &Agent, turn: TurnId, text: &str) -> bool {
    if agent.waiting().next().is_none() || !schedule(text) {
        return false;
    }
    let Some(live) = agent.live().filter(|t| t.id() == turn) else {
        return false;
    };
    let Ok(request) = message_at(log, live.message_seq()) else {
        return false;
    };
    let work = casual_check::split(&request.text).map_or(request.text.as_str(), |(_, work)| work);
    if !owner(&request) || !casual_check::planning(work) {
        return false;
    }
    for queued in agent.waiting() {
        if queued.id <= turn || !queued.origin.is_user_send() || agent.holds(queued.id) {
            break;
        }
        let Ok(message) = message_at(log, queued.message_seq) else {
            break;
        };
        if !owner(&message) {
            break;
        }
        if super::super::deadline::limit(&message.text).is_some() {
            return true;
        }
        if !super::style_only(&message.text) {
            break;
        }
    }
    false
}

pub(crate) fn label(text: &mut String) {
    if !text.starts_with(LABEL) {
        // A pending limit does not waive the other plan safeguards.
        super::Amendment::Plan(None).present(text);
        text.insert_str(0, LABEL);
    }
}

// Save only the fact that the reply preceded a pending limit. Do not
// copy mutable queue contents into the answer or change the raw text.
pub(crate) fn mark(item: &mut NewItem) -> Result<(), ActorError> {
    let mut body: serde_json::Value =
        serde_json::from_slice(&item.body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    body["_casual_pending_limit"] = true.into();
    item.body = serde_json::to_vec(&body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    Ok(())
}

pub(super) fn marked(log: &dyn AgentLog, reply: &super::Reply) -> Result<bool, ActorError> {
    if !schedule(&reply.text) {
        return Ok(false);
    }
    #[derive(serde::Deserialize)]
    struct Marker {
        #[serde(default)]
        _casual_pending_limit: bool,
    }
    Ok(log
        .find(&reply.id)?
        .filter(|item| item.turn == Some(reply.turn))
        .and_then(|item| serde_json::from_slice::<Marker>(&item.body).ok())
        .is_some_and(|m| m._casual_pending_limit))
}

#[test]
fn casual_draft_distinguishes_schedules_from_check_results() {
    for plan in [
        "Proposed migration schedule. Awaiting signoff.",
        "**Timeline:**",
        "## Week 1 — safety review",
        "Phase 2: inventory",
    ] {
        assert!(schedule(plan), "{plan}");
    }
    for observation in [
        "Replay finished with four failures.",
        "Batch 22 completed.",
        "No changes to the schedule.",
        "I’ll prepare a schedule once the checks finish.",
        "> Week 2: release",
        "```\nTimeline:\n```",
    ] {
        assert!(!schedule(observation), "{observation}");
    }
}
