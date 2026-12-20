//! Read the active command without flushing buffered output or changing
//! the original operation. A silent provider may be buffering its results.
use super::super::*;

fn completed(line: &str) -> Option<u64> {
    let mut words = line.trim().trim_end_matches('.').split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("batch") {
        return None;
    }
    let label = words.next()?.trim_end_matches(':');
    let number = label.strip_prefix('#').unwrap_or(label);
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let state = words.next()?.to_ascii_lowercase();
    if words.next().is_some()
        || !matches!(
            state.as_str(),
            "complete" | "completed" | "finished" | "done"
        )
    {
        return None;
    }
    number.parse().ok()
}

impl Actor {
    pub(super) fn casual_batch(
        &self,
        expected: TurnId,
        question: &str,
    ) -> Result<Option<String>, ActorError> {
        let Some(Turn::Running(live)) = self.recorder.agent().live() else {
            return Ok(None);
        };
        if live.id != expected
            || !live.origin.is_user()
            || self.audience_of(expected)? == clarp_kernel::coordination::AGENTS
        {
            return Ok(None);
        }
        let Some(running) = self.live.as_ref().filter(|l| l.turn == expected) else {
            return Ok(None);
        };
        let Some(trace) = running.trace_id.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let replay = question.to_ascii_lowercase().contains("replay");
        let mut calls = running.calls.iter().filter(|call| {
            let command = call.input["command"]
                .as_str()
                .or_else(|| call.input["cmd"].as_str())
                .unwrap_or_default();
            call.turn == expected.0
                && call.origin.is_user()
                && call.trace_id.as_deref() == Some(trace)
                && call.status == ToolStatus::Running
                && matches!(
                    call.name.to_ascii_lowercase().as_str(),
                    "bash" | "shell" | "exec_command" | "command_execution"
                )
                && (!replay
                    || command
                        .to_ascii_lowercase()
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|s| s == "replay"))
        });
        let Some(call) = calls.next() else {
            return Ok(None);
        };
        if calls.next().is_some() {
            return Ok(None);
        }
        let Some(mut lines) = self.shown.running_output(trace, &call.id) else {
            return Ok(None);
        };
        Ok(Some(match lines.find_map(completed) {
            Some(number) => format!("Batch {number} is the latest I’ve seen finish."),
            None => {
                "I haven’t seen a batch finish in the output yet. I’m still waiting for the result."
                    .into()
            }
        }))
    }
}

#[test]
fn casual_progress_uses_only_complete_lines() {
    assert_eq!(completed("Batch #22: completed."), Some(22));
    assert_eq!(completed("Batch 8 complete"), Some(8));
    for line in [
        "Batch 9 failed",
        "Batch 10 started",
        "Batch +1 complete",
        "Batch 22 complete soon",
        "expect Batch 8 complete",
        "Batch 8",
    ] {
        assert_eq!(completed(line), None)
    }
}
