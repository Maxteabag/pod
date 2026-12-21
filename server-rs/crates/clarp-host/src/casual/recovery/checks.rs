//! Report a completed check on a failed request without inferring that the
//! entire task succeeded or that an earlier edit should be repeated.
use super::{Entry, Page, ToolCall, ToolStatus};

fn command(call: &ToolCall) -> Option<&str> {
    if !matches!(call.status, ToolStatus::Ok | ToolStatus::Error)
        || !matches!(
            call.name.as_str(),
            "shell" | "bash" | "Bash" | "Shell" | "exec_command" | "command_execution"
        )
        || call.ended_at_ms? < call.started_at_ms
        || call.input["run_in_background"] == true
        || call.input["background"] == true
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
    clarp_actor::casual_results::test_counts(call)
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

/// Attach the earlier result only to its own completed command. Never
/// infer counts from a later test run or from an assistant's summary.
fn preceding_check(question: &str, call: &ToolCall, next: &ToolCall) -> Option<String> {
    let cmd = command(call)?;
    if cmd != clarp_actor::casual_results::requested(question.lines().next()?)?
        || call.ended_at_ms? > next.started_at_ms
        || !super::super::chatter::clean(cmd)
    {
        return None;
    }
    let (passed, failed) = clarp_actor::casual_results::test_counts(call)?;
    let (_, script) = cmd.split_once(' ')?;
    Some(format!(
        "`{script}` reported {passed} passed and {failed} failed. "
    ))
}

/// Only adjacent, ordered observations can establish the stage of a
/// check. A diff proves which path was listed, not who changed it.
fn report(question: &str, calls: &[&ToolCall]) -> Option<String> {
    let (last, prior) = calls.split_last()?;
    let previous = prior.last().copied().filter(|call| {
        call.ended_at_ms
            .is_some_and(|end| end <= last.started_at_ms)
    });
    let (counts, before, after) = if let Some(counts) = tests(last) {
        let before = previous.and_then(|diff| changed(question, diff).map(|path| (diff, path)));
        (counts, before, None)
    } else {
        let path = changed(question, last)?;
        (tests(previous?)?, None, Some(path))
    };
    let (passed, failed) = counts;
    let mut report = String::new();
    if let Some((diff, path)) = before {
        if let [.., earlier, _] = prior
            && let Some(summary) = preceding_check(question, earlier, diff)
        {
            report.push_str(&summary);
        }
        report.push_str(&format!("The diff listed `{path}`. "));
    }
    let stage = if before.is_some() { " then" } else { "" };
    report.push_str(&format!(
        "`unittest`{stage} reported {passed} passed and {failed} failed."
    ));
    if let Some(path) = after {
        report.push_str(&format!(" The subsequent diff listed `{path}`."));
    }
    report.push_str(" My response was interrupted afterward. I can review what remains without repeating the edits.");
    Some(report)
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
    fn casual_recovery_keeps_results_with_their_commands() {
        let make = |cmd: &str, output: &str, start, status| ToolCall {
            name: "shell".into(),
            input: json!({"cmd":cmd}),
            status,
            output: Some(output.to_owned()),
            started_at_ms: start,
            ended_at_ms: Some(start + 1),
            ..Default::default()
        };
        let check = make(
            "python3 verify.py",
            "test_a ... FAIL\ntest_b ... FAIL\nRan 2 tests in 0.1s\nFAILED (failures=2)",
            1,
            ToolStatus::Error,
        );
        let diff = make("git diff --name-only", "items.py", 3, ToolStatus::Ok);
        let unit = make(
            "python3 -B -m unittest -v",
            "test_a ... ok\ntest_b ... FAIL\nRan 2 tests in 0.1s\nFAILED (failures=1)",
            5,
            ToolStatus::Error,
        );
        let request = "Run python3 verify.py first. Then fix items.py and run tests.";
        let text = report(request, &[&check, &diff, &unit]).unwrap();
        assert!(text.starts_with("`verify.py` reported 0 passed and 2 failed. The diff listed `items.py`. `unittest` then reported 1 passed and 1 failed."));
        let later = make("git diff --name-only", "items.py", 7, ToolStatus::Ok);
        let text = report(request, &[&check, &unit, &later]).unwrap();
        assert!(text.starts_with(
            "`unittest` reported 1 passed and 1 failed. The subsequent diff listed `items.py`."
        ));
        for invalid in [
            ToolCall {
                ended_at_ms: Some(4),
                ..check.clone()
            },
            ToolCall {
                output: Some("FAILED (failures=2)".into()),
                ..check.clone()
            },
            ToolCall {
                input: json!({"cmd":"python3 other.py"}),
                ..check.clone()
            },
            ToolCall {
                input: json!({"cmd":"python3 verify.py","background":true}),
                ..check.clone()
            },
        ] {
            let text = report(request, &[&invalid, &diff, &unit]).unwrap();
            assert!(!text.contains("verify.py") && !text.contains("2 failed"));
            assert!(text.contains("`unittest` then reported 1 passed and 1 failed"));
        }
        let truncated = ToolCall {
            output: None,
            ..unit.clone()
        };
        assert!(report(request, &[&check, &diff, &truncated]).is_none());
    }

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
