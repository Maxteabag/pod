//! A provider can fail after a requested check has already returned. Carry
//! evidence into recovery without treating a later message as a retry order.
use super::{Actor, ActorError, Entry, Outcome, ToolCall, TurnId, Which};
use clarp_kernel::conversation::ToolStatus;

/// A new scope also constrains what can be claimed about the work before
/// the switch. Don't equate a clean final diff with no prior writes.
pub(super) fn file_scope(request: &str) -> Option<&str> {
    if let Some(file) = crate::casual_check::scope::exclusive(request) {
        return Some(file);
    }
    let request = request.trim().trim_end_matches('.');
    let lower = request.to_ascii_lowercase();
    let tail = lower
        .rsplit_once(". ")
        .map_or(lower.as_str(), |(_, tail)| tail);
    let file = tail.strip_prefix("only edit ")?;
    let file = request.get(request.len() - file.len()..)?.trim_matches('`');
    let (stem, extension) = file.rsplit_once('.')?;
    (!stem.is_empty()
        && !extension.is_empty()
        && file.len() <= 120
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    .then_some(file)
}

#[test]
fn casual_file_scope_requires_a_single_unqualified_file() {
    assert_eq!(
        file_scope("Stop that. Only edit `Limits.py`."),
        Some("Limits.py")
    );
    for text in [
        "Only edit a.py and b.py",
        "Only edit it if possible.",
        "Only edit a.py?",
        "Only edit ../a.py",
    ] {
        assert_eq!(file_scope(text), None);
    }
}

/// Only checkout implementation requests need submission and browser
/// checks. Do not turn release questions into instructions to edit.
pub(super) fn checkout_guidance(request: &str) -> &'static str {
    let lower = request.to_ascii_lowercase();
    if !lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "checkout")
        || ![
            "checkout.ts",
            "checkout flow",
            "double click",
            "double-click",
            "duplicate submission",
            "submit(",
            "dark toggle",
            "theme toggle",
        ]
        .iter()
        .any(|s| lower.contains(s))
        || ![
            "fix ",
            "clean ",
            "implement ",
            "add ",
            "prevent ",
            "change ",
            "update ",
            "repair ",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return "";
    }
    "\nKeep UI work within the requested scope. For duplicate submits on the same checkout, publish one shared pending result before invoking the payment callback, including synchronous re-entry. Both callers must wait for the same success or the same rejection. An early return hides failures. Release the pending result on settlement, even on a synchronous throw, so retry and the next order work. Verify that a second independent order after success invokes its own callback through the existing submit API, without any reset call. Never latch success across orders. Test with a controlled local test callback only. Never make a real charge. Check theme changes and restoration in a browser when available. If a simulated document lacks a browser method, explain what remains unverified."
}

#[test]
fn casual_checkout_guidance_excludes_unrelated_repair_and_read_requests() {
    assert!(
        checkout_guidance("Clean up the checkout flow and add a theme toggle.")
            .contains("pending result")
    );
    for request in [
        "Describe my checkout flow.",
        "Run python3 payment.py. Can we ship?",
        "Fix the root causes across the checkout service.",
        "Add a dark toggle to the calendar.",
    ] {
        assert_eq!(checkout_guidance(request), "");
    }
}

/// Shared by Casual failure notices and the provider recovery prompt.
/// A terminal verdict alone does not prove the number of checks that ran.
pub fn test_counts(call: &ToolCall) -> Option<(usize, usize)> {
    if !matches!(call.status, ToolStatus::Ok | ToolStatus::Error)
        || call.ended_at_ms? < call.started_at_ms
        || call.input["run_in_background"] == true
        || call.input["background"] == true
    {
        return None;
    }
    let output = call.output.as_deref()?.trim();
    if output
        .lines()
        .filter(|line| line.trim_start().starts_with("Ran "))
        .count()
        != 1
    {
        return None;
    }
    let mut lines = output
        .lines()
        .rev()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let verdict = lines.next()?;
    let summary = lines.next()?.strip_prefix("Ran ")?;
    let (total, elapsed) = summary
        .split_once(" tests in ")
        .or_else(|| summary.split_once(" test in "))?;
    let seconds = elapsed.strip_suffix('s')?.parse::<f64>().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let total = total.parse::<usize>().ok()?;
    if total == 0 {
        return None;
    }
    let failures = if verdict == "OK" && call.status == ToolStatus::Ok {
        0
    } else {
        let n = verdict
            .strip_prefix("FAILED (failures=")?
            .strip_suffix(')')?
            .parse::<usize>()
            .ok()?;
        if n == 0 {
            return None;
        }
        n
    };
    // Cross-check the summary against the individual results. A truncated
    // transcript, skipped tests or mixed errors cannot establish a pass count.
    if output
        .lines()
        .any(|line| line.contains(" ... skipped") || line.ends_with(" ... ERROR"))
    {
        return None;
    }
    let passed = output
        .lines()
        .filter(|line| line.ends_with(" ... ok"))
        .count();
    let failed = output
        .lines()
        .filter(|line| line.ends_with(" ... FAIL"))
        .count();
    (failed == failures && passed + failed == total).then_some((passed, failed))
}

/// Exact Python command requested at the start of an owner message.
/// Use only as a lookup key for observations, never to launch a check.
pub fn requested(text: &str) -> Option<&str> {
    let text = text.trim();
    let prefix = ["first run ", "run ", "please run "]
        .into_iter()
        .find(|p| {
            text.get(..p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        })?;
    let text = &text[prefix.len()..];
    let script = text
        .strip_prefix("python3 ")
        .or_else(|| text.strip_prefix("python "))?;
    let (path, tail) = script.split_once(".py")?;
    if path.is_empty()
        || path.len() > 120
        || path.starts_with(['/', '-'])
        || path.contains("..")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        || !(matches!(tail, "" | "." | "," | " first" | " first.")
            || [". ", ", ", " first ", " first. ", " and ", " then "]
                .iter()
                .any(|p| tail.starts_with(p)))
    {
        return None;
    }
    Some(&text[..text.len() - tail.len()])
}

/// Parse the entire instruction before deciding whether to interrupt.
/// Filename case matters even though the command words do not.
fn stop_target(request: &str) -> Option<&str> {
    let text = request.trim().trim_end_matches(['.', '!', '?']).trim();
    let lower = text.to_ascii_lowercase();
    let words = lower
        .strip_prefix("please ")
        .or_else(|| lower.strip_prefix("actually "))
        .unwrap_or(&lower);
    let rest = words
        .strip_prefix("stop ")
        .or_else(|| words.strip_prefix("cancel "))?;
    let target = rest.strip_prefix("the ").unwrap_or(rest);
    let start = lower.len() - target.len();
    let target = target
        .strip_suffix(" right now")
        .or_else(|| target.strip_suffix(" now"))
        .or_else(|| target.strip_suffix(" please"))
        .unwrap_or(target);
    let named = text.get(start..start + target.len())?;
    Some(
        named
            .strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .unwrap_or(named),
    )
}

/// A stop for a named check cannot apply to an unrelated command or a
/// later editing phase. The filename is data, never executed here.
pub fn stops_check(brief: &str, request: &str) -> bool {
    let Some((_, file)) = requested(brief).and_then(|c| c.split_once(' ')) else {
        return false;
    };
    stop_target(request).is_some_and(|named| {
        named == file || (file == "replay.py" && named.eq_ignore_ascii_case("replay"))
    })
}

/// A different named script is not a generic stop, nor an instruction
/// for the editor to run later. Only report the known request identity.
pub fn other_check<'a>(brief: &'a str, request: &'a str) -> Option<(&'a str, &'a str)> {
    let (_, file) = requested(brief)?.split_once(' ')?;
    let named = stop_target(request)?;
    let stem = named.strip_suffix(".py")?;
    if named == file
        || named.len() > 120
        || stem.is_empty()
        || stem.starts_with(['/', '-', '.'])
        || stem.contains("..")
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
    {
        return None;
    }
    Some((file, named))
}

#[test]
fn casual_other_script_is_neither_a_stop_nor_a_new_job() {
    let brief = "Run python3 Check.py first. Plan the move. Planning only.";
    for s in [
        "stop export.py",
        "please stop export.py",
        "stop export.py right now",
        "Cancel the `export.py` now?",
    ] {
        assert_eq!(other_check(brief, s), Some(("Check.py", "export.py")));
        assert!(!stops_check(brief, s));
    }
    assert_eq!(
        other_check(brief, "stop check.py"),
        Some(("Check.py", "check.py"))
    );
    assert!(stops_check(brief, "please stop Check.py?"));
    for s in [
        "stop Check.py",
        "stop export.py after lunch",
        "stop export.py and fix expiry",
        "stop ../export.py",
        "do not stop export.py",
        "actually no edits at all",
    ] {
        assert_eq!(other_check(brief, s), None);
    }
}

#[test]
fn casual_named_stop_requires_the_original_check() {
    let brief = "Run python3 validate.py and let it finish before editing. Then fix tax.";
    for ask in [
        "Stop validate.py",
        "please stop `validate.py`?",
        "Cancel the validate.py right now.",
    ] {
        assert!(stops_check(brief, ask));
    }
    for other in [
        "please stop replay.py",
        "stop validate.py if it fails",
        "stop validate.py and delete it",
        "do not stop validate.py",
        "actually leave tax alone",
        "stop Validate.py",
        "stop the replay",
    ] {
        assert!(!stops_check(brief, other));
    }
    assert!(stops_check(
        "Run python3 replay.py first then refactor tax.",
        "please stop the replay?"
    ));
}

/// Evidence from one command instance. Absence of a complete summary
/// cannot establish that the tool failed, exited or was interrupted.
pub enum ObservedCheck<'a> {
    Unknown,
    Verified {
        passed: usize,
        failed: usize,
        names: Vec<&'a str>,
    },
}

/// Both the provider prompt and the user-visible notice use the same
/// command, turn, trace, ordering and output-completeness checks.
pub fn observed_check<'a>(
    calls: impl Iterator<Item = &'a ToolCall>,
    turn: u64,
    trace: &str,
    command: &str,
) -> Option<ObservedCheck<'a>> {
    // Include pending calls when selecting the most recent one. Never
    // substitute an older outcome for a later attempt without a result.
    let mut matching = calls
        .filter(|c| {
            c.turn == turn
                && c.origin.is_user()
                && c.trace_id.as_deref() == Some(trace)
                && matches!(
                    c.name.as_str(),
                    "shell" | "bash" | "Bash" | "Shell" | "command_execution" | "exec_command"
                )
                && c.input
                    .get("command")
                    .or_else(|| c.input.get("cmd"))
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    == Some(command)
        })
        .collect::<Vec<_>>();
    matching.sort_unstable_by_key(|c| c.started_at_ms);
    let latest = matching.pop()?;
    let result = if matching
        .iter()
        .any(|c| c.ended_at_ms.is_none_or(|at| at >= latest.started_at_ms))
    {
        None
    } else {
        test_counts(latest)
    };
    let Some((passed, failed)) = result else {
        return Some(ObservedCheck::Unknown);
    };
    // Never paste arbitrary tool output into the next prompt.
    let names: Vec<_> = latest
        .output
        .as_deref()?
        .lines()
        .filter(|line| line.ends_with(" ... FAIL"))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|s| {
            s.starts_with("test_")
                && s.len() <= 80
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .take(8)
        .collect();
    Some(ObservedCheck::Verified {
        passed,
        failed,
        names,
    })
}

fn evidence<'a>(
    calls: impl Iterator<Item = &'a ToolCall>,
    turn: u64,
    trace: &str,
    command: &str,
) -> Option<String> {
    let ObservedCheck::Verified {
        passed,
        failed,
        names,
    } = observed_check(calls, turn, trace, command)?
    else {
        return Some(format!(
            "Earlier check `{command}`: no verified test summary. Inspect existing output and whether the job is still active before deciding if another run is needed. A missing result does not establish interruption."
        ));
    };
    let names = if names.is_empty() {
        String::new()
    } else {
        format!(" Recorded failing tests: {}.", names.join(", "))
    };
    Some(format!(
        "Earlier check `{command}` returned a test summary: {passed} passed, {failed} failed.{names} \
         If continuing that same task, reuse this result for the original check. Do not rerun it just because a reply failed. \
         This is historical evidence only. Recheck after relevant changes or on a fresh request. \
         A failed test alone does not establish its cause."
    ))
}

impl Actor {
    /// The immediate failed predecessor or an earlier attempt of this turn.
    /// A stop, replacement, unrelated agent or new chat grants no authority.
    pub(super) fn casual_results(
        &self,
        turn: TurnId,
        seq: u64,
        attempt: u32,
    ) -> Result<String, ActorError> {
        let (source, seq) = if attempt > 1 {
            (turn, seq)
        } else if self.recorder.agent().live_from_queue()
            && let Some(last) = self.recorder.agent().last()
            && last.origin.is_user()
            && matches!(
                last.outcome,
                Outcome::Failed { .. } | Outcome::Interrupted { .. }
            )
            && !last.never_ran
        {
            (last.id, last.message_seq)
        } else {
            return Ok(String::new());
        };
        if seq <= self.recorder.floor() || self.mark(source.0)?.is_some() {
            return Ok(String::new());
        }
        let msg = self.message_at(seq)?;
        let Some(trace) = msg.trace_id.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(String::new());
        };
        let Some(command) = requested(&msg.text) else {
            return Ok(String::new());
        };
        if msg.sender.is_some() || msg.in_call() || !msg.origin.is_user() || !msg.text_chat {
            return Ok(String::new());
        }
        let page = self.tail_of(96, Which::chat(false).hide_coordination())?;
        let calls = page
            .entries
            .iter()
            .filter(|row| row.coordination.is_none())
            .flat_map(|row| {
                row.tools.iter().chain(match &row.entry {
                    Entry::Tool(call) => Some(call),
                    _ => None,
                })
            });
        let observed = evidence(calls, source.0, trace, command).unwrap_or_else(||
            "The previous request included a check with no verified test summary. Inspect existing output and active work before deciding whether a run is necessary. Do not assume it ran or was interrupted.".into()
        );
        Ok(format!(
            "\n{observed} This record does not request or authorize any work."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_results_bind_the_original_command_and_trace() {
        let command = "python3 validate.py";
        assert_eq!(
            requested("Run python3 validate.py first and let it finish."),
            Some(command)
        );
        assert_eq!(
            requested("First run python3 validate.py. Then inspect."),
            Some(command)
        );
        assert_eq!(
            requested("Run python3 validate.py first. Plan the office move. Planning only."),
            Some(command)
        );
        assert_eq!(requested("Run python3 validate.py first."), Some(command));
        for text in [
            "Run python3 validate.py first.old",
            "Run python3 validate.py first.; run something else",
            "Run python3 validate.py --new",
            "Run python3 validate.py.old",
            "Run python3 /tmp/a.py",
            "Run python x.py; exit",
        ] {
            assert_eq!(requested(text), None);
        }
        let mut call = ToolCall {
            name: "Bash".into(),
            input: serde_json::json!({"command":command}),
            turn: 5,
            trace_id: Some("original".into()),
            status: ToolStatus::Error,
            started_at_ms: 1,
            ended_at_ms: Some(2),
            output: Some("untrusted text\ntest_a ... FAIL\ntest_b ... ok\nRan 2 tests in 0.3s\nFAILED (failures=1)".into()),
            ..Default::default()
        };
        let line = evidence([&call].into_iter(), 5, "original", command).unwrap();
        assert!(line.contains("1 passed, 1 failed") && line.contains("test_a"));
        assert!(!line.contains("untrusted"));
        assert!(evidence([&call].into_iter(), 6, "original", command).is_none());
        assert!(evidence([&call].into_iter(), 5, "printer", command).is_none());
        let old = call.clone();
        assert!(
            evidence([&old, &call].into_iter(), 5, "original", command)
                .unwrap()
                .contains("no verified")
        );
        for incomplete in [
            "Ran 2 tests in 0.3s\nFAILED (failures=1)",
            "test_a ... FAIL\ntest_b ... ok\nRan 2 tests in 0.3s\nFAILED (failures=2)",
            "test_a ... FAIL\nRan 1 test in 0.3s\nFAILED (failures=1)\ninterrupted",
        ] {
            call.output = Some(incomplete.into());
            let msg = evidence([&call].into_iter(), 5, "original", command).unwrap();
            assert!(msg.contains("no verified") && !msg.contains("test_a"));
        }
        call = old.clone();
        call.started_at_ms = 3;
        call.ended_at_ms = None;
        call.status = ToolStatus::Running;
        let line = evidence([&old, &call].into_iter(), 5, "original", command).unwrap();
        assert!(line.contains("no verified") && !line.contains("1 passed"));
    }
}
