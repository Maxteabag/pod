//! Report a completed check on a failed request without inferring that the
//! entire task succeeded or that an earlier edit should be repeated.
use super::{Entry, Page, ToolCall, ToolStatus};

fn command(call: &ToolCall) -> Option<&str> {
    if !matches!(call.status, ToolStatus::Ok | ToolStatus::Error)
        || !matches!(
            call.name.as_str(),
            "shell" | "bash" | "Bash" | "Shell" | "exec_command" | "command_execution"
        )
        || call.ended_at_ms.is_none()
    {
        return None;
    }
    call.input
        .get("command")
        .or_else(|| call.input.get("cmd"))?
        .as_str()
        .map(str::trim)
}

fn tests(call: &ToolCall) -> Option<(usize, usize)> {
    if !matches!(
        command(call)?,
        "python3 -m unittest -v"
            | "python -m unittest -v"
            | "python3 -B -m unittest -v"
            | "python -B -m unittest -v"
    ) {
        return None;
    }
    let output = call.output.as_deref()?.trim();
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

fn changed<'a>(question: &str, call: &'a ToolCall) -> Option<&'a str> {
    if command(call)? != "git diff --name-only" || call.status != ToolStatus::Ok {
        return None;
    }
    let path = call.output.as_deref()?.trim();
    if path.is_empty()
        || path.len() > 120
        || path.starts_with(['.', '/'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
        || !super::super::chatter::clean(path)
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        || !question
            .split(|c: char| !(c.is_alphanumeric() || "._-/".contains(c)))
            .any(|part| part.trim_end_matches('.') == path)
    {
        return None;
    }
    Some(path)
}

/// Only the most recent contiguous checks can describe the last known
/// tree. An intervening operation might invalidate either observation.
fn report(question: &str, calls: &[&ToolCall]) -> Option<String> {
    let mut recent = calls.iter().rev().copied();
    let last = recent.next()?;
    let (counts, file) = if let Some(counts) = tests(last) {
        (
            counts,
            recent
                .next()
                .filter(|prev| prev.ended_at_ms.is_some_and(|t| t <= last.started_at_ms))
                .and_then(|prev| changed(question, prev)),
        )
    } else {
        let path = changed(question, last)?;
        let prev = recent.next()?;
        if prev.ended_at_ms? > last.started_at_ms {
            return None;
        }
        (tests(prev)?, Some(path))
    };
    let (passed, failed) = counts;
    let target = file
        .map(|path| format!("The diff listed `{path}`."))
        .unwrap_or_else(|| "The test run finished.".into());
    Some(format!(
        "{target} The tests reported {passed} passed and {failed} failed. My response was interrupted afterward. I can review what remains without repeating the edits."
    ))
}

/// Scope every observation to the owner request. Never attach the repair's
/// results to a status question, even when both failed on the same page.
pub(super) fn confirmed(page: &Page, turn: u64, trace: &str, question: &str) -> Option<String> {
    // A correction may supply the filename only when the check finishes.
    // Include actual inputs grouped into this writer, never a nearby chat row.
    let mut requested = question.to_owned();
    for row in &page.entries {
        if !row.live
            && row.coordination.is_none()
            && let Entry::Message(message) = &row.entry
            && message.origin.is_user()
            && message.sender.is_none()
            && row.read_into.as_ref().is_some_and(|link| {
                link.at == clarp_actor::conversation::ReadAt::Start
                    && link.turn == turn
                    && link.trace_id == trace
            })
        {
            requested.push('\n');
            requested.push_str(&clarp_speech::markup::strip_hidden_blocks(&message.text));
        }
    }
    let words = requested.to_ascii_lowercase();
    if !words
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|s| matches!(s, "test" | "tests" | "unittest" | "suite"))
        || words.contains("payment")
        || super::super::asks_batch(question)
    {
        return None;
    }
    let mut calls: Vec<_> = page
        .entries
        .iter()
        .filter(|row| row.coordination.is_none() && !row.live)
        .flat_map(|row| {
            row.tools.iter().chain(match &row.entry {
                Entry::Tool(call) => Some(call),
                _ => None,
            })
        })
        .filter(|call| {
            call.turn == turn && call.trace_id.as_deref() == Some(trace) && call.origin.is_user()
        })
        .collect();
    calls.sort_by_key(|call| call.started_at_ms);
    report(&requested, &calls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn casual_evidence_rejects_truncation_stale_results_and_unrelated_paths() {
        let diff = ToolCall {
            name: "Bash".into(),
            input: json!({"command":"git diff --name-only"}),
            output: Some("items.py\n".into()),
            status: ToolStatus::Ok,
            ended_at_ms: Some(5),
            ..Default::default()
        };
        let mut test = ToolCall {
            name: "shell".into(),
            input: json!({"cmd":"python3 -m unittest -v"}),
            output: Some(
                "test_a ... ok\ntest_b ... FAIL\nRan 2 tests in 0.003s\n\nFAILED (failures=1)"
                    .into(),
            ),
            started_at_ms: 6,
            ended_at_ms: Some(10),
            status: ToolStatus::Error,
            ..Default::default()
        };
        let text = report("Fix items.py.", &[&diff, &test]).unwrap();
        assert!(text.contains("items.py") && text.contains("1 passed and 1 failed"));
        assert!(
            !report("Check another file", &[&diff, &test])
                .unwrap()
                .contains("items.py")
        );
        assert!(report("Fix items.py.", &[&test, &ToolCall::default()]).is_none());
        let mut page = Page::default();
        for mut call in [diff.clone(), test.clone()] {
            call.trace_id = Some("repair".into());
            call.turn = 2;
            page.entries.push(clarp_actor::conversation::Versioned::of(
                Entry::Tool(call),
                1,
                1,
            ));
        }
        let question = "Fix items.py and run tests.";
        assert!(
            confirmed(&page, 2, "repair", question)
                .unwrap()
                .contains("1 passed and 1 failed")
        );
        assert!(confirmed(&page, 2, "status", question).is_none());
        assert!(confirmed(&page, 3, "repair", question).is_none());
        assert!(confirmed(&page, 2, "repair", "Which batch finished last?").is_none());
        use clarp_actor::conversation::{ReadAt, ReadInto, Versioned};
        let mut correction = Versioned::of(
            Entry::Message(clarp_kernel::conversation::Message {
                text: "Only change items.py.".into(),
                ..Default::default()
            }),
            3,
            0,
        );
        correction.read_into = Some(ReadInto {
            at: ReadAt::Start,
            turn: 2,
            trace_id: "repair".into(),
        });
        page.entries.push(correction);
        let named = |p: &Page| {
            confirmed(p, 2, "repair", "Run all tests.")
                .unwrap()
                .contains("items.py")
        };
        assert!(named(&page));
        page.entries[2].read_into.as_mut().unwrap().turn = 3;
        assert!(!named(&page));
        page.entries[2].read_into.as_mut().unwrap().turn = 2;
        page.entries[2].coordination = Some("private".into());
        assert!(!named(&page));
        page.entries[1].coordination = Some("private".into());
        assert!(confirmed(&page, 2, "repair", question).is_none());
        test.output = Some("Ran 2 tests in 0.003s\nFAILED (failures=1)".into());
        assert!(report("Fix items.py.", &[&diff, &test]).is_none());
    }
}
