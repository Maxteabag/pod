//! Publish a requested, verified observation alongside the tool result. The
//! original user message survives the split between a check and its repair.
use super::*;

pub(super) fn requested(text: &str) -> bool {
    wants_result(text, true)
}

fn wants_result(text: &str, passed: bool) -> bool {
    let lower = text.to_ascii_lowercase().replace('’', "'");
    if [
        "no updates",
        "no progress",
        "don't update",
        "don't send",
        "do not update",
        "do not send",
        "stay quiet",
        "stop updating",
        "final only",
        "only the final",
        "no more updates",
        "no interim",
        "stop sending",
        "just the final",
        "don't keep me",
        "do not keep me",
        "without updates",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
        || lower.contains("```")
    {
        return false;
    }
    lower.split(['.', '!', '\n', ';']).any(|part| {
        let part = part.trim();
        let request = part.strip_prefix("please ").unwrap_or(part);
        (passed && request == "let me know when the tests pass")
            || matches!(
                request,
                "let me know when something meaningful happens"
                    | "keep me posted"
                    | "keep me updated"
                    | "send progress updates"
                    | "keep me posted on progress"
                    | "tell me when the tests finish"
                    | "let me know when the tests finish"
                    | "keep me in the loop"
            )
    })
}

fn counts(text: &str, call: &ToolCall, cwd: &std::path::Path) -> Option<(usize, usize)> {
    if !matches!(
        call.name.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "command_execution" | "exec_command"
    ) || !matches!(call.status, ToolStatus::Ok | ToolStatus::Error)
    {
        return None;
    }
    let mut command = call
        .input
        .get("command")
        .or_else(|| call.input.get("cmd"))?
        .as_str()?
        .trim();
    if let Some(cd) = command.strip_prefix("cd ") {
        let (path, rest) = cd.split_once(" && ")?;
        if path != cwd.to_str()?
            || !path.starts_with('/')
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        {
            return None;
        }
        command = rest;
    }
    let wrapped = command.strip_suffix("; echo \"EXIT=$?\"");
    let command = wrapped.unwrap_or(command);
    let python = command
        .strip_prefix("python3 ")
        .or_else(|| command.strip_prefix("python "))?;
    if !matches!(
        python,
        "-m unittest -v" | "-m unittest discover -v" | "-m unittest" | "-m unittest discover"
    ) && casual_results::requested(text) != Some(command)
    {
        return None;
    }
    let mut normalized;
    let result = if wrapped.is_some() {
        let (output, trailer) = call.output.as_deref()?.trim_end().rsplit_once('\n')?;
        normalized = call.clone();
        normalized.status = match trailer.trim() {
            "EXIT=1" => ToolStatus::Error,
            "EXIT=0" => ToolStatus::Ok,
            _ => return None,
        };
        normalized.output = Some(output.to_owned());
        &normalized
    } else {
        call
    };
    let (passed, failed) = casual_results::test_counts(result)?;
    if (failed == 0) != (result.status == ToolStatus::Ok) {
        return None;
    }
    Some((passed, failed))
}

pub(super) fn milestone(
    batch: &Batch<'_>,
    turn: TurnId,
    call: &ToolCall,
    cwd: &std::path::Path,
    at: i64,
    notes: u32,
) -> Result<Option<AgentNote>, ActorError> {
    let agent = batch.agent();
    let Some(Turn::Running(owner)) = agent.live() else {
        return Ok(None);
    };
    if owner.id != turn
        || call.turn != turn.0
        || !call.origin.is_user_send()
        || agent.stopping().is_some()
        || agent.moved().is_some()
        || agent.waiting().next().is_some()
        || notes > 1
        || call.ended_at_ms.is_none()
        || call.output.is_none()
        || conversation::mark_of(batch.log(), turn.0)?.is_some()
    {
        return Ok(None);
    }
    let message = message_at(batch.log(), owner.message_seq)?;
    if !message.text_chat
        || message.sender.is_some()
        || message.in_call()
        || message.trace_id.as_deref().is_none_or(str::is_empty)
        || message.trace_id != call.trace_id
        || !requested(&message.text)
    {
        return Ok(None);
    }
    let Some((passed, failed)) = counts(&message.text, call, cwd) else {
        return Ok(None);
    };
    if failed > 0 && !wants_result(&message.text, false) {
        return Ok(None);
    }
    let total = passed + failed;
    // Stable keys survive new attempts, reattachment and the repair handoff.
    // Only a green rerun covering at least the earlier count warrants a
    // second update. Never claim all the work is done from a test result.
    let first = format!("casual-tests-{}", turn.0);
    let id = match (notes, batch.log().find(&first)?) {
        (0, None) => first,
        (1, Some(prior)) if failed == 0 && at.saturating_sub(prior.ts_ms) >= 8_000 => {
            let Some(Entry::Note(note)) = Entry::from_item(&prior).ok().flatten() else {
                return Ok(None);
            };
            let prior_total = if note.text == "The test failed." {
                Some(1)
            } else {
                note.text
                    .split_once(" of ")
                    .and_then(|(_, rest)| rest.strip_suffix(" tests failed."))
                    .and_then(|s| s.parse::<usize>().ok())
            };
            if note.turn != turn.0
                || note.trace_id != message.trace_id
                || prior_total.is_none_or(|n| n > total)
            {
                return Ok(None);
            }
            let id = format!("casual-tests-passed-{}", turn.0);
            if batch.log().find(&id)?.is_some() {
                return Ok(None);
            }
            id
        }
        _ => return Ok(None),
    };
    let text = match (total, failed) {
        (1, 0) => "The test passed.".into(),
        (1, _) => "The test failed.".into(),
        (_, 0) => format!("All {total} tests passed in this run."),
        _ => format!("{failed} of {total} tests failed."),
    };
    Ok(Some(AgentNote {
        id,
        turn: turn.0,
        trace_id: message.trace_id,
        text,
    }))
}

#[test]
fn casual_progress_needs_affirmative_request_and_matching_test_evidence() {
    for request in [
        "Please keep me posted!",
        "Fix it. Let me know when something meaningful happens.",
    ] {
        assert!(requested(request));
    }
    for request in [
        "Fix it.",
        "Keep me posted?",
        "Stay quiet. Keep me posted.",
        "Keep me posted. Actually, just the final.",
        "Show `keep me posted`.",
    ] {
        assert!(!requested(request));
    }
    assert!(requested("Let me know when the tests pass."));
    assert!(!wants_result("Let me know when the tests pass.", false));
    let path = std::path::Path::new("/work");
    let text = "First run python3 demo.py and let it finish. Keep me updated.";
    let mut call = ToolCall {
        input: serde_json::json!({"command":"cd /work && python3 demo.py; echo \"EXIT=$?\""}),
        name: "Bash".into(),
        status: ToolStatus::Ok,
        started_at_ms: 1,
        ended_at_ms: Some(2),
        output: Some("test_a ... FAIL\nRan 1 test in 0.4s\nFAILED (failures=1)\nEXIT=1".into()),
        ..Default::default()
    };
    assert_eq!(counts(text, &call, path), Some((0, 1)));
    assert_eq!(counts("Run python3 other.py.", &call, path), None);
    assert_eq!(
        counts(text, &call, std::path::Path::new("/elsewhere")),
        None
    );
    call.output = Some(call.output.unwrap().replace("EXIT=1", "EXIT=0"));
    assert_eq!(counts(text, &call, path), None);
    call.input = serde_json::json!({"command":"echo python3 demo.py"});
    assert_eq!(counts(text, &call, path), None);
}
