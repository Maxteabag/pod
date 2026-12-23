//! Typed fluid actions for Shift-Left Track C (`ConversationDirector`) and the deterministic
//! Physics P2 process-exit barrier (`cancel_and_wait`).

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, getpgid, kill_process, kill_process_group, test_kill_process};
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

impl PivotMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::WaitThenSwitch => "wait_then_switch",
            Self::HardCancelAndRestart => "hard_cancel_and_restart",
        }
    }
}

impl DirectorAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReplyNow { .. } => "reply_now",
            Self::HoldSilent { .. } => "hold_silent",
            Self::SteerOrPivot { .. } => "steer_or_pivot",
            Self::SurfaceUrgent { .. } => "surface_urgent",
        }
    }
}

/// What the model declares the words it wrote rest on. The Host acts on this, never on the
/// words ([`super::policy`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// The answer stands in the published chat, the workspace or the worker's own findings.
    Verified,
    /// A greeting, thanks or small talk: there is nothing to look up.
    Chitchat,
    /// Advice that holds on its own: it says nothing about what the user's systems are now.
    GeneralAdvice,
    /// Any part of what was asked is not known from what the Director was given.
    Unverified,
    /// A change the user asked for is made.
    FinishedChange,
    /// A test, build or check gave a result the user asked for.
    VerifiedResult,
    /// The work cannot go on without the user.
    NeedsTheUser,
    /// The worker reads, searches or looks around, whatever it hit or missed on the way.
    StillLooking,
}

impl Basis {
    /// Whether words that rest on this can stand as the whole answer to a message.
    pub fn settles_a_message(self) -> bool {
        !matches!(self, Self::Unverified | Self::StillLooking)
    }

    /// Whether words that rest on this are worth telling a user who asked nothing.
    pub fn is_news(self) -> bool {
        matches!(
            self,
            Self::FinishedChange | Self::VerifiedResult | Self::NeedsTheUser
        )
    }
}

/// When the acknowledgement says the user's message is taken up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckPromise {
    AfterCurrentWork,
    BeforeCurrentWorkChangesAnything,
    NothingAboutOrder,
}

/// A decision with what the model declared about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectorDecision {
    pub action: DirectorAction,
    /// The message takes back, warns about, pauses or corrects the running work.
    pub corrects_running_work: bool,
    pub basis: Option<Basis>,
    pub ack_promises: Option<AckPromise>,
}

#[derive(Deserialize)]
struct Declared {
    #[serde(default)]
    corrects_running_work: Option<bool>,
    #[serde(default)]
    basis: Option<Basis>,
    #[serde(default)]
    ack_promises: Option<AckPromise>,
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
  "required": ["corrects_running_work", "basis", "action", "text", "reason", "mode", "updated_brief", "ack_promises", "user_ack", "kind"],
  "properties": {
    "corrects_running_work": { "type": ["boolean", "null"] },
    "basis": {
      "type": ["string", "null"],
      "enum": ["verified", "chitchat", "general_advice", "unverified", "finished_change", "verified_result", "needs_the_user", "still_looking", null]
    },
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
    "ack_promises": {
      "type": ["string", "null"],
      "enum": ["after_current_work", "before_current_work_changes_anything", "nothing_about_order", null]
    },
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

/// Parse a decision: the action, and what the model declared about it.
pub fn parse_director_decision(raw: &str) -> Result<DirectorDecision, String> {
    let action = parse_director_action(raw)?;
    let declared: Declared = serde_json::from_str(extract_json(raw))
        .map_err(|err| format!("invalid director declaration json: {err}"))?;
    Ok(DirectorDecision {
        action,
        corrects_running_work: declared.corrects_running_work.unwrap_or(false),
        basis: declared.basis,
        ack_promises: declared.ack_promises,
    })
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

/// Physics P2 exit barrier: send `SIGTERM` to the entire child process group and descendant tree,
/// wait up to `grace`, escalate to `SIGKILL` on the process group and all surviving descendants
/// if any remain alive, and return `CancelOutcome::Exited` ONLY after the OS confirms the root
/// PID and every descendant / process-group member has exited.
pub fn cancel_and_wait(pid: u32, grace: Duration, kill_timeout: Duration) -> CancelOutcome {
    let Some(target) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return CancelOutcome::AlreadyGone;
    };
    let mut tracked = collect_tree_pids(pid);
    let pgid = target_process_group(target);
    if !any_alive(&tracked, pgid) {
        return CancelOutcome::AlreadyGone;
    }
    let started = Instant::now();
    signal_tree(&tracked, pgid, Signal::TERM);
    if wait_tree_until_gone(pid, &mut tracked, pgid, grace) {
        return CancelOutcome::Exited {
            signal: CancelSignal::SigTerm,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
    }
    // Re-scan before SIGKILL to catch any late-spawned children before hard termination.
    tracked.extend(collect_tree_pids(pid));
    signal_tree(&tracked, pgid, Signal::KILL);
    if wait_tree_until_gone(pid, &mut tracked, pgid, kill_timeout) {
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
/// exit barrier confirms process termination. On timeout, surface an honest blocker instead, and
/// where the work had ended by itself, say that it had: nothing was stopped.
pub fn hard_cancel_ack(outcome: CancelOutcome, requested_ack: Option<&str>) -> Option<String> {
    match outcome {
        CancelOutcome::Exited { .. } => requested_ack
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        CancelOutcome::AlreadyGone => Some(
            "That work had already finished when I got to this, so I'm taking what you sent now."
                .to_owned(),
        ),
        CancelOutcome::TimedOut { .. } => Some(
            "Still waiting for the previous run to exit before switching — I have not started the new task yet."
                .to_owned(),
        ),
    }
}

fn target_process_group(target: Pid) -> Option<Pid> {
    let own_pgid = getpgid(None).ok()?;
    let target_pgid = getpgid(Some(target)).ok()?;
    // Only signal the process group when the target is in a distinct group from this Host process.
    (target_pgid != own_pgid).then_some(target_pgid)
}

fn signal_tree(pids: &BTreeSet<u32>, pgid: Option<Pid>, signal: Signal) {
    if let Some(group) = pgid {
        let _ = kill_process_group(group, signal);
    }
    for &raw in pids {
        if let Some(target) = i32::try_from(raw).ok().and_then(Pid::from_raw) {
            let _ = kill_process(target, signal);
        }
    }
}

fn wait_tree_until_gone(
    root_pid: u32,
    tracked: &mut BTreeSet<u32>,
    pgid: Option<Pid>,
    limit: Duration,
) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        tracked.extend(collect_tree_pids(root_pid));
        if !any_alive(tracked, pgid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn any_alive(pids: &BTreeSet<u32>, pgid: Option<Pid>) -> bool {
    for &raw in pids {
        if let Some(target) = i32::try_from(raw).ok().and_then(Pid::from_raw)
            && process_alive(target, raw)
        {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(group) = pgid
        && linux_group_has_live_members(group.as_raw_nonzero().get())
    {
        return true;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = pgid;
    false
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

fn collect_tree_pids(root_pid: u32) -> BTreeSet<u32> {
    let mut pids = BTreeSet::new();
    pids.insert(root_pid);
    #[cfg(target_os = "linux")]
    {
        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(raw) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<u32>().ok())
                else {
                    continue;
                };
                if let Some((state, ppid, _)) = linux_proc_stat(raw)
                    && state != "Z"
                    && state != "X"
                {
                    children_by_parent.entry(ppid).or_default().push(raw);
                }
            }
        }
        let mut stack = vec![root_pid];
        while let Some(parent) = stack.pop() {
            if let Some(kids) = children_by_parent.get(&parent) {
                for &kid in kids {
                    if pids.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
    }
    pids
}

#[cfg(target_os = "linux")]
fn linux_group_has_live_members(pgid: i32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(raw) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some((state, _, pgrp)) = linux_proc_stat(raw)
            && pgrp == pgid
            && state != "Z"
            && state != "X"
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn linux_proc_stat(pid: u32) -> Option<(String, u32, i32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.to_owned();
    let ppid = fields.next()?.parse::<u32>().ok()?;
    let pgrp = fields.next()?.parse::<i32>().ok()?;
    Some((state, ppid, pgrp))
}

#[cfg(target_os = "linux")]
fn is_linux_zombie(pid: u32) -> bool {
    match linux_proc_stat(pid) {
        Some((state, _, _)) => state == "Z" || state == "X",
        None => true,
    }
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

        let ended_by_itself = hard_cancel_ack(
            CancelOutcome::AlreadyGone,
            Some("Stopped the tax refactor."),
        )
        .unwrap();
        assert!(!ended_by_itself.contains("Stopped"), "{ended_by_itself}");
    }

    #[test]
    fn a_decision_carries_what_the_model_declared_and_nothing_is_assumed_of_the_rest() {
        let full = parse_director_decision(
            r#"{"corrects_running_work":true,"basis":"unverified","action":"steer_or_pivot","text":null,"reason":null,"mode":"wait_then_switch","updated_brief":"Look at the shot.","ack_promises":"before_current_work_changes_anything","user_ack":"First.","kind":null}"#,
        )
        .unwrap();
        assert!(full.corrects_running_work);
        assert_eq!(full.basis, Some(Basis::Unverified));
        assert_eq!(
            full.ack_promises,
            Some(AckPromise::BeforeCurrentWorkChangesAnything)
        );
        let bare = parse_director_decision(r#"{"action":"reply_now","text":"Hi."}"#).unwrap();
        assert_eq!(
            (bare.corrects_running_work, bare.basis, bare.ack_promises),
            (false, None, None)
        );
    }

    #[test]
    fn cancel_and_wait_terminates_entire_process_group_and_descendants_before_returning() {
        use std::os::unix::process::CommandExt as _;
        let pid_file = std::env::temp_dir().join(format!(
            "clarp-cancel-tree-{}-{}.pid",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let script = format!("sleep 30 & echo $! > {}; wait", pid_file.to_string_lossy());
        let mut parent = Command::new("sh")
            .args(["-c", &script])
            .process_group(0)
            .spawn()
            .unwrap();
        let parent_pid = parent.id();
        let deadline = Instant::now() + Duration::from_secs(2);
        let child_pid = loop {
            if let Ok(raw) = std::fs::read_to_string(&pid_file)
                && let Ok(parsed) = raw.trim().parse::<u32>()
            {
                break parsed;
            }
            assert!(Instant::now() < deadline, "child pid file never appeared");
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = std::fs::remove_file(&pid_file);

        let outcome = cancel_and_wait(
            parent_pid,
            Duration::from_millis(500),
            Duration::from_secs(2),
        );
        let _ = parent.wait();
        assert!(outcome.is_exited());
        let child_target = Pid::from_raw(i32::try_from(child_pid).unwrap()).unwrap();
        assert!(
            !process_alive(child_target, child_pid),
            "descendant child PID {child_pid} must be dead before cancel_and_wait returns"
        );
    }
}
