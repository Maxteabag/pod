//! Typed fluid actions for Shift-Left Track C (`ConversationDirector`) and the deterministic
//! Physics P2 process-exit barrier (`cancel_and_wait`).

use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde::{Deserialize, Serialize};

/// The four fluid actions the `ConversationDirector` can emit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DirectorAction {
    /// Immediate read-only answer grounded in observed state; never interrupts the worker.
    ReplyNow { text: String },
    /// Suppress routine preambles or tool churn to protect the user's flow.
    HoldSilent { reason: String },
    /// Steer, queue after the current prerequisite, or hard-cancel and restart the worker.
    SteerOrPivot {
        mode: PivotMode,
        updated_brief: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_ack: Option<String>,
    },
    /// Surface a verified milestone, blocker, decision gate, or final outcome.
    SurfaceUrgent { text: String, kind: UrgentKind },
}

/// How `SteerOrPivot` adjusts the single-writer worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PivotMode {
    Steer,
    WaitThenSwitch,
    HardCancelAndRestart,
}

/// Severity/category for `SurfaceUrgent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrgentKind {
    Milestone,
    Blocker,
    Decision,
    Final,
}

/// JSON Schema handed to `clarp_backend::Reading::schema` for strict structured output.
/// Lists every property in `required` with nullable optional fields so OpenAI/Codex strict
/// `--output-schema` validation accepts it without rejecting the call.
pub const ACTION_SCHEMA: &str = r#"{
  "type": "object",
  "required": ["action", "text", "reason", "mode", "updated_brief", "user_ack", "kind"],
  "properties": {
    "action": {
      "type": "string",
      "enum": ["reply_now", "hold_silent", "steer_or_pivot", "surface_urgent"]
    },
    "text": { "type": ["string", "null"] },
    "reason": { "type": ["string", "null"] },
    "mode": {
      "type": ["string", "null"],
      "enum": ["steer", "wait_then_switch", "hard_cancel_and_restart", null]
    },
    "updated_brief": { "type": ["string", "null"] },
    "user_ack": { "type": ["string", "null"] },
    "kind": {
      "type": ["string", "null"],
      "enum": ["milestone", "blocker", "decision", "final", null]
    }
  },
  "additionalProperties": false
}"#;

/// Parse and validate a `DirectorAction` from raw model output (plain JSON or fenced ```json).
pub fn parse_director_action(raw: &str) -> Result<DirectorAction, String> {
    let body = extract_json(raw);
    let action: DirectorAction =
        serde_json::from_str(body).map_err(|err| format!("invalid director action json: {err}"))?;
    match &action {
        DirectorAction::ReplyNow { text } if text.trim().is_empty() => {
            Err("reply_now text must not be empty".to_owned())
        }
        DirectorAction::SteerOrPivot { updated_brief, .. } if updated_brief.trim().is_empty() => {
            Err("steer_or_pivot updated_brief must not be empty".to_owned())
        }
        DirectorAction::SurfaceUrgent { text, .. } if text.trim().is_empty() => {
            Err("surface_urgent text must not be empty".to_owned())
        }
        _ => Ok(action),
    }
}

fn extract_json(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .split_once('\n')
            .map_or(rest, |(_, body)| body)
            .trim_start();
        if let Some(inner) = after_lang.strip_suffix("```") {
            return inner.trim();
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && start <= end
    {
        return &trimmed[start..=end];
    }
    trimmed
}

/// Signal that terminated a worker process at the Physics P2 exit barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelSignal {
    SigTerm,
    SigKill,
}

/// Verified outcome of the deterministic Physics P2 process-exit barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Process was already gone before any signal was delivered.
    AlreadyGone,
    /// Process exited cleanly after the recorded signal.
    Exited {
        signal: CancelSignal,
        elapsed_ms: u64,
    },
    /// Process could not be confirmed dead within `grace + kill_timeout`.
    TimedOut { elapsed_ms: u64 },
}

impl CancelOutcome {
    /// True only when the target PID is verified to have exited.
    pub fn is_exited(self) -> bool {
        matches!(self, Self::AlreadyGone | Self::Exited { .. })
    }
}

/// Physics P2 exit barrier: send `SIGTERM`, wait up to `grace`, escalate to `SIGKILL` if still
/// alive, and return `CancelOutcome::Exited` ONLY after the OS confirms the PID has exited.
pub fn cancel_and_wait(pid: u32, grace: Duration, kill_timeout: Duration) -> CancelOutcome {
    let Some(target) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return CancelOutcome::AlreadyGone;
    };
    if !process_alive(target, pid) {
        return CancelOutcome::AlreadyGone;
    }
    let started = Instant::now();
    if kill_process(target, Signal::TERM).is_err() && !process_alive(target, pid) {
        return CancelOutcome::AlreadyGone;
    }
    if wait_until_gone(target, pid, grace) {
        return CancelOutcome::Exited {
            signal: CancelSignal::SigTerm,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
    }
    let _ = kill_process(target, Signal::KILL);
    if wait_until_gone(target, pid, kill_timeout) {
        return CancelOutcome::Exited {
            signal: CancelSignal::SigKill,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
    }
    CancelOutcome::TimedOut {
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

/// Truthfulness invariant for hard cancels: emit the requested user confirmation ONLY after the
/// exit barrier confirms process termination. On timeout, surface an honest blocker instead.
pub fn hard_cancel_ack(outcome: CancelOutcome, requested_ack: Option<&str>) -> Option<String> {
    if outcome.is_exited() {
        requested_ack
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    } else {
        Some(
            "Still waiting for the previous run to exit before switching — I have not started the new task yet."
                .to_owned(),
        )
    }
}

fn wait_until_gone(target: Pid, raw_pid: u32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if !process_alive(target, raw_pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn process_alive(target: Pid, raw_pid: u32) -> bool {
    if test_kill_process(target).is_err() {
        return false;
    }
    #[cfg(target_os = "linux")]
    if is_linux_zombie(raw_pid) {
        return false;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = raw_pid;
    true
}

#[cfg(target_os = "linux")]
fn is_linux_zombie(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return true;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| state == "Z" || state == "X")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn parses_all_four_director_actions_and_rejects_empty_payloads() {
        let reply = parse_director_action(r#"{"action":"reply_now","text":"Batch 8 is running."}"#)
            .unwrap();
        assert_eq!(
            reply,
            DirectorAction::ReplyNow {
                text: "Batch 8 is running.".into()
            }
        );

        let silent = parse_director_action(
            "```json\n{\"action\":\"hold_silent\",\"reason\":\"routine tick\"}\n```",
        )
        .unwrap();
        assert_eq!(
            silent,
            DirectorAction::HoldSilent {
                reason: "routine tick".into()
            }
        );

        let pivot = parse_director_action(
            r#"{"action":"steer_or_pivot","mode":"hard_cancel_and_restart","updated_brief":"Fix limits.py only.","user_ack":"Stopped tax work; switching to limits.py."}"#,
        )
        .unwrap();
        assert_eq!(
            pivot,
            DirectorAction::SteerOrPivot {
                mode: PivotMode::HardCancelAndRestart,
                updated_brief: "Fix limits.py only.".into(),
                user_ack: Some("Stopped tax work; switching to limits.py.".into()),
            }
        );

        let urgent = parse_director_action(
            r#"{"action":"surface_urgent","kind":"blocker","text":"Approval needed before deploy."}"#,
        )
        .unwrap();
        assert_eq!(
            urgent,
            DirectorAction::SurfaceUrgent {
                text: "Approval needed before deploy.".into(),
                kind: UrgentKind::Blocker,
            }
        );

        assert!(parse_director_action(r#"{"action":"reply_now","text":"   "}"#).is_err());
        assert!(
            parse_director_action(
                r#"{"action":"steer_or_pivot","mode":"steer","updated_brief":""}"#
            )
            .is_err()
        );
        assert!(parse_director_action("not json").is_err());
    }

    #[test]
    fn action_schema_satisfies_strict_required_properties_and_parses_null_fields() {
        let schema: serde_json::Value = serde_json::from_str(ACTION_SCHEMA).unwrap();
        let props = schema["properties"].as_object().unwrap();
        let required: std::collections::HashSet<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for key in props.keys() {
            assert!(
                required.contains(key.as_str()),
                "strict schema must include property `{key}` in `required`"
            );
        }
        let strict_reply = parse_director_action(
            r#"{"action":"reply_now","text":"On batch 8.","reason":null,"mode":null,"updated_brief":null,"user_ack":null,"kind":null}"#,
        )
        .unwrap();
        assert_eq!(
            strict_reply,
            DirectorAction::ReplyNow {
                text: "On batch 8.".into()
            }
        );
    }

    #[test]
    fn cancel_and_wait_terminates_sigterm_responsive_child_before_returning() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let outcome = cancel_and_wait(pid, Duration::from_secs(2), Duration::from_secs(2));
        let _ = child.wait();
        assert!(matches!(
            outcome,
            CancelOutcome::Exited {
                signal: CancelSignal::SigTerm,
                ..
            }
        ));
        assert!(outcome.is_exited());
    }

    #[test]
    fn cancel_and_wait_escalates_to_sigkill_when_sigterm_is_ignored() {
        let mut child = Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 30"])
            .spawn()
            .unwrap();
        let pid = child.id();
        // Give the shell a brief moment to install its SIGTERM trap.
        std::thread::sleep(Duration::from_millis(80));
        let outcome = cancel_and_wait(pid, Duration::from_millis(120), Duration::from_secs(2));
        let _ = child.wait();
        assert!(matches!(
            outcome,
            CancelOutcome::Exited {
                signal: CancelSignal::SigKill,
                ..
            }
        ));
        assert!(outcome.is_exited());
    }

    #[test]
    fn cancel_and_wait_reports_already_gone_for_exited_pid() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        let _ = child.wait();
        let outcome = cancel_and_wait(pid, Duration::from_millis(50), Duration::from_millis(50));
        assert_eq!(outcome, CancelOutcome::AlreadyGone);
        assert!(outcome.is_exited());
    }

    #[test]
    fn truthfulness_invariant_never_emits_false_stopped_ack_on_timeout() {
        let timed_out = CancelOutcome::TimedOut { elapsed_ms: 500 };
        let ack = hard_cancel_ack(timed_out, Some("Stopped the tax refactor."));
        assert!(ack.is_some());
        assert!(!ack.as_deref().unwrap().contains("Stopped the tax refactor"));

        let exited = CancelOutcome::Exited {
            signal: CancelSignal::SigTerm,
            elapsed_ms: 15,
        };
        assert_eq!(
            hard_cancel_ack(exited, Some("Stopped the tax refactor.")),
            Some("Stopped the tax refactor.".to_owned())
        );
    }
}
