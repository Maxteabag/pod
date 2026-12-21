//! While a deadline is pending, publish the check result in place of
//! dated instructions. Never promote an obsolete schedule on refresh.
use super::{ActorError, TurnId, owner};
use crate::{casual_check, casual_results, message_at};
use clarp_kernel::agent::Agent;
use clarp_kernel::conversation::ToolCall;
use clarp_ports::log::{AgentLog, NewItem};

const LABEL: &str =
    "**Draft** — A time limit was still pending when this schedule was written.\n\n";

/// A tool can finish in the same batch as the first draft. Capture its
/// counts before publication without retaining output or waiting for I/O.
pub(crate) struct Check {
    command: String,
    trace: String,
    call_id: Option<String>,
    ambiguous: bool,
    pub(crate) counts: Option<(usize, usize)>,
}

impl Check {
    pub(crate) fn new(checking: bool, request: &super::Message) -> Option<Box<Self>> {
        if !checking || !owner(request) {
            return None;
        }
        let (command, _) = casual_check::checked_plan(&request.text)?;
        Some(Box::new(Self {
            command: command.to_owned(),
            trace: request.trace_id.clone().filter(|s| !s.is_empty())?,
            call_id: None,
            ambiguous: false,
            counts: None,
        }))
    }

    pub(crate) fn observe(&mut self, call: &ToolCall, turn: TurnId, trace: Option<&str>) {
        if self.ambiguous
            || call.turn != turn.0
            || trace != Some(self.trace.as_str())
            || call.trace_id.as_ref().is_some_and(|id| id != &self.trace)
            || !call.origin.is_user()
            || !casual_results::runs_command(call, &self.command)
        {
            return;
        }
        if call.id.is_empty()
            || self.call_id.get_or_insert_with(|| call.id.clone()).as_str() != call.id.as_str()
        {
            self.ambiguous = true;
            self.counts = None;
            return;
        }
        self.counts = casual_results::test_counts(call);
    }
}

// A numbered list may be the only indication of dates. Start withholding
// at the rollout heading so an incomplete streamed date cannot slip through.
fn concrete(text: &str) -> bool {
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
        let heading = lower.trim_matches(['#', '*', ' ', ':']);
        if matches!(
            heading,
            "short rollout" | "rollout" | "rollout schedule" | "migration schedule" | "timeline"
        ) {
            return true;
        }
        let words = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty());
        let mut previous = "";
        for word in words {
            if matches!(previous, "day" | "week" | "month" | "hour" | "minute")
                && super::super::deadline::amount(word).is_some()
            {
                return true;
            }
            previous = word;
        }
        false
    })
}

fn schedule(text: &str) -> bool {
    if text.starts_with(LABEL) {
        return false;
    }
    if concrete(text) {
        return true;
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

pub(crate) fn label(text: &mut String, counts: Option<(usize, usize)>) {
    if concrete(text) {
        let result = match counts {
            Some((passed, failed)) => {
                format!("The check finished with {passed} passed and {failed} failed.")
            }
            None => "The check result is unverified.".to_owned(),
        };
        *text = format!(
            "{result} The schedule needs revision. If verification and sign-off can’t fit within your time limit, postpone rollout."
        );
    } else if !text.starts_with(LABEL) {
        // A pending limit does not waive the other plan safeguards.
        super::Amendment::Plan(None).present(text);
        text.insert_str(0, LABEL);
    }
}

// Save only the observations available at publication. No mutable
// queue contents, raw output or later results belong on this reply.
pub(crate) fn mark(item: &mut NewItem, counts: Option<(usize, usize)>) -> Result<(), ActorError> {
    let mut body: serde_json::Value =
        serde_json::from_slice(&item.body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    body["_casual_pending_limit"] = true.into();
    if let Some(pair) = counts {
        body["_casual_check_counts"] = serde_json::json!(pair);
    }
    item.body = serde_json::to_vec(&body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    Ok(())
}

#[derive(serde::Deserialize)]
pub(super) struct Marker {
    #[serde(default)]
    _casual_pending_limit: bool,
    #[serde(default, rename = "_casual_check_counts")]
    pub(super) counts: Option<(usize, usize)>,
}

pub(super) fn marked(
    log: &dyn AgentLog,
    reply: &super::Reply,
) -> Result<Option<Marker>, ActorError> {
    if !schedule(&reply.text) {
        return Ok(None);
    }
    Ok(log
        .find(&reply.id)?
        .filter(|item| item.turn == Some(reply.turn))
        .and_then(|item| serde_json::from_slice::<Marker>(&item.body).ok())
        .filter(|m| m._casual_pending_limit))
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

#[test]
fn pending_limit_withholds_dated_steps_and_uses_only_observed_counts() {
    for line in [
        "## Short rollout",
        "2. **Day 3:** sign off",
        "On day three, sign off.",
        "Week 2 — approval",
        "| Day 3 | approval |",
    ] {
        let mut text = format!("All 9 passed.\n{line}");
        assert!(schedule(&text));
        let mut missing = text.clone();
        label(&mut text, Some((0, 4)));
        assert!(text.starts_with("The check finished with 0 passed and 4 failed."));
        assert!(!text.contains(line) && !text.contains("9 passed"));
        label(&mut missing, None);
        assert!(missing.contains("unverified") && !missing.contains("passed"));
    }
    for quoted in ["> Day 3: approval", "```\nDay 3: approval\n```"] {
        assert!(!schedule(quoted));
    }
}

#[test]
fn pending_check_rejects_unrelated_partial_and_repeated_calls() {
    let mut check = Check {
        command: "python3 verify.py".into(),
        trace: "original".into(),
        call_id: None,
        ambiguous: false,
        counts: None,
    };
    let mut call = ToolCall {
        id: "one".into(),
        turn: 9,
        name: "Bash".into(),
        input: serde_json::json!({"command":"python3 other.py"}),
        status: clarp_kernel::conversation::ToolStatus::Error,
        started_at_ms: 10,
        ended_at_ms: Some(20),
        output: Some("test_total ... FAIL\nRan 1 test in 0.1s\nFAILED (failures=1)".into()),
        ..Default::default()
    };
    check.observe(&call, TurnId(9), Some("original"));
    assert!(check.counts.is_none());
    call.input["command"] = "python3 verify.py".into();
    check.observe(&call, TurnId(9), Some("side"));
    check.observe(&call, TurnId(10), Some("original"));
    assert!(check.counts.is_none());
    check.observe(&call, TurnId(9), Some("original"));
    assert_eq!(check.counts, Some((0, 1)));
    let output = call.output.take();
    check.observe(&call, TurnId(9), Some("original"));
    assert!(check.counts.is_none());
    call.output = output;
    call.id = "another".into();
    check.observe(&call, TurnId(9), Some("original"));
    assert!(check.counts.is_none());
}
