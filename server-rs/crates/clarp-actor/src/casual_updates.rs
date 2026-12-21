//! Publish a requested, verified observation alongside the tool result. The
//! original user message survives the split between a check and its repair.
use super::*;
pub(crate) mod observation;
pub(crate) mod replacement;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Preference {
    Default,
    Updates,
    Passing,
    Quiet,
}

fn preference(text: &str) -> Preference {
    use Preference::*;
    let lower = text
        .to_ascii_lowercase()
        .replace('’', "'")
        .replace("actually, ", "actually ")
        .replace(" but ", ", ")
        .replace(" and ", ", ");
    let mut choice = Default;
    let mut fenced = false;
    for line in lower.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.trim_start().starts_with('>') {
            continue;
        }
        for part in line.split(['.', '!', ';', ',']) {
            let mut s = part.trim();
            let revised =
                s.starts_with("actually ") || s.starts_with("instead ") || s.ends_with(" instead");
            for prefix in ["actually ", "instead ", "but ", "please "] {
                s = s.strip_prefix(prefix).unwrap_or(s);
            }
            s = s.strip_suffix(" instead").unwrap_or(s);
            let negative = ["do not ", "don't ", "no need to ", "stop "]
                .iter()
                .find_map(|p| s.strip_prefix(p));
            if matches!(
                s,
                "stay quiet"
                    | "keep quiet"
                    | "no updates"
                    | "no more updates"
                    | "no progress updates"
                    | "no interim updates"
                    | "no interim messages"
                    | "no need for updates"
                    | "no progress reports"
                    | "without updates"
                    | "only report at the end"
                    | "just the final"
                    | "only the final"
                    | "only the final report"
                    | "just the final report"
                    | "final only"
                    | "stop updating"
            ) || (s.starts_with("no updates ") && !s.starts_with("no updates to "))
                || negative.is_some_and(|action| {
                    [
                        "keep me posted",
                        "keep me updated",
                        "update me",
                        "updating me",
                        "let me know",
                        "notify me",
                        "interrupt me",
                        "send updates",
                        "send me updates",
                        "send any updates",
                        "send progress updates",
                        "send me progress updates",
                        "sending updates",
                        "sending progress updates",
                        "post updates",
                        "post progress",
                        "give me updates",
                        "give me progress reports",
                    ]
                    .iter()
                    .any(|verb| {
                        action == *verb
                            || action
                                .strip_prefix(verb)
                                .is_some_and(|rest| rest.starts_with(' '))
                    })
                })
            {
                choice = Quiet;
            } else if choice != Quiet || revised {
                match s {
                    "let me know when the tests pass" => choice = Passing,
                    "let me know when something meaningful happens"
                    | "keep me posted"
                    | "keep me updated"
                    | "send progress updates"
                    | "keep me posted on progress"
                    | "tell me when the tests finish"
                    | "let me know when the tests finish"
                    | "keep me in the loop" => choice = Updates,
                    _ => {}
                }
            }
        }
    }
    choice
}

pub(super) fn requested(text: &str) -> bool {
    matches!(preference(text), Preference::Updates | Preference::Passing)
}

pub(super) fn guidance(text: &str) -> &'static str {
    match preference(text) {
        Preference::Default => "",
        Preference::Quiet => {
            "\nThe user wants no progress reports. Save verified findings for the final answer."
        }
        Preference::Passing => {
            "\nThe user requested an update only when tests pass. A confirmed verbose test result is shared automatically. Avoid duplicate announcements."
        }
        Preference::Updates => {
            "\nKeep progress in this chat. Send a brief factual update when you verify a cause or blocker. No external notifications or setup. Complete verbose test results are shared automatically. Do not repeat counts as a separate update or infer a cause from them."
        }
    }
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

/// A clean run of a different suite is not evidence of recovery. Compare
/// the full verbose test identities, including their module and class.
fn covers(prior: &ToolCall, current: &ToolCall) -> bool {
    fn names(call: &ToolCall) -> std::collections::BTreeSet<&str> {
        call.output
            .as_deref()
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                line.strip_suffix(" ... ok")
                    .or_else(|| line.strip_suffix(" ... FAIL"))
            })
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect()
    }
    let old = names(prior);
    !old.is_empty() && old.is_subset(&names(current))
}

pub(super) fn milestone(
    batch: &Batch<'_>,
    turn: TurnId,
    call: &ToolCall,
    cwd: &std::path::Path,
    pending: Option<&ToolCall>,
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
    if failed > 0 && preference(&message.text) != Preference::Updates {
        return Ok(None);
    }
    let total = passed + failed;
    // Store at most one initial result and one verified recovery. The
    // first call may be in this same uncommitted spool window.
    let first = format!("casual-tests-{}", turn.0);
    let id = match notes {
        0 if batch.log().find(&first)?.is_none() => first,
        1 if failed == 0 => {
            let saved;
            let previous = if let Some(pending) = pending {
                pending
            } else {
                let Some(prior) = batch.log().find(&first)? else {
                    return Ok(None);
                };
                let Some(Entry::Note(note)) = Entry::from_item(&prior).ok().flatten() else {
                    return Ok(None);
                };
                if note.turn != turn.0 || note.trace_id != message.trace_id {
                    return Ok(None);
                }
                // The original note and its tool result were written
                // consecutively in a single journal transaction.
                let Some(row) = batch.log().read_before(prior.seq, Kinds::ALL, 1)?.pop() else {
                    return Ok(None);
                };
                let Some(Entry::Tool(tool)) = Entry::from_item(&row).ok().flatten() else {
                    return Ok(None);
                };
                saved = tool;
                &saved
            };
            if previous.turn != turn.0
                || previous.trace_id != message.trace_id
                || !previous.origin.is_user_send()
                || previous
                    .ended_at_ms
                    .is_none_or(|end| end > call.started_at_ms)
                || !counts(&message.text, previous, cwd)
                    .is_some_and(|(ok, bad)| bad > 0 && ok + bad <= total)
                || !covers(previous, call)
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
    assert!(preference("Let me know when the tests pass.") == Preference::Passing);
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

/// Reconcile a retrospective claim only against observations from
/// this request. Preserve what was unknown at an earlier status check.
pub(crate) fn present(
    log: &dyn AgentLog,
    turn: u64,
    request: Seq,
    trace: Option<&str>,
    reply_id: Option<&str>,
    text: &mut String,
) -> Result<(), ActorError> {
    let recap = observation::candidate(text);
    let timing = replacement::candidate(text);
    if !recap && !timing && !text.contains("pod-admin") {
        return Ok(());
    }
    let Some(trace) = trace.filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let original = message_at(log, request)?;
    if original.trace_id.as_deref() != Some(trace)
        || original.sender.is_some()
        || original.in_call()
        || !original.text_chat
        || !original.origin.is_user_send()
    {
        return Ok(());
    }
    if timing && replacement::switching(&original.text)
        && let Some(receipt) = replacement::read(log, request)?
    {
        receipt.present(text);
    }
    if recap {
        let before = match reply_id {
            Some(id) => log.find(id)?.map_or(0, |item| item.seq),
            None => Seq::MAX,
        };
        if observation::uncertain(log, turn, request, before)? {
            observation::reconcile(text);
        }
    }
    if !text.contains("pod-admin") || !requested(&original.text)
        || original.text.to_ascii_lowercase().contains("pod-admin")
    {
        return Ok(());
    }
    let published = log.find(&format!("casual-tests-{turn}"))?.is_some_and(|item| {
        item.seq > request && matches!(Entry::from_item(&item), Ok(Some(Entry::Note(note)))
            if note.turn == turn && note.trace_id.as_deref() == Some(trace) && !note.text.trim().is_empty())
    });
    explain_delivery(text, published);
    Ok(())
}

fn explain_delivery(text: &mut String, published: bool) {
    // Leave quotations, command examples and ordinary troubleshooting intact.
    if text.contains("```") || text.contains("~~~") {
        return;
    }
    let mut result = String::new();
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let Some((sentence, tail)) = line.split_once('.') else {
            result.push_str(line);
            continue;
        };
        let normalized = sentence
            .to_ascii_lowercase()
            .replace('’', "'")
            .replace('`', "");
        let caveat = matches!(
            normalized.as_str(),
            "live progress notifications were unavailable because pod-admin was missing"
                | "pod-admin isn't installed here, so i couldn't send you updates while i worked"
                | "pod-admin is unavailable, so i couldn't send progress updates"
                | "i couldn't send progress updates because pod-admin was unavailable"
        );
        if !caveat || (!tail.is_empty() && !tail.starts_with(char::is_whitespace)) {
            result.push_str(line);
            continue;
        }
        changed = true;
        let rest = tail.trim_start_matches([' ', '\t']);
        if !published {
            result.push_str("I couldn’t send an interim update.");
            if !rest.trim().is_empty() {
                result.push(' ');
            }
        }
        if !published || !rest.trim().is_empty() {
            result.push_str(rest);
        }
    }
    if changed {
        *text = if result.trim().is_empty() {
            "I shared the test results above.".into()
        } else {
            result.trim_end().to_owned()
        };
    }
}

#[test]
fn casual_delivery_caveats_keep_the_commit_and_actual_blocker() {
    let caveat = "`pod-admin` isn't installed here, so I couldn't send you updates while I worked.";
    for published in [true, false] {
        let mut text = format!(
            "The adapter is missing. Payment is unverified.\n\n{caveat} Nothing is committed yet."
        );
        explain_delivery(&mut text, published);
        assert!(text.starts_with("The adapter is missing. Payment is unverified."));
        assert!(text.ends_with("Nothing is committed yet."));
        assert!(!text.contains("pod-admin"));
        assert_eq!(text.contains("couldn’t send"), !published);
    }
    for example in [
        format!("> {caveat}"),
        format!("```text\n{caveat}\n```"),
        "The pod-admin executable was missing from PATH.".to_owned(),
    ] {
        let mut text = example.clone();
        explain_delivery(&mut text, true);
        assert_eq!(text, example);
    }
}

#[test]
fn casual_progress_negation_is_bound_to_its_object() {
    for s in [
        "Run python3 replay.py. Don’t edit anything. Keep me posted.",
        "Do not update the README. Keep me posted.",
        "Keep me posted. Do not send the files anywhere.",
        "No updates to the files. Keep me posted.",
        "No updates. Actually, keep me posted.",
        "No progress reports. Keep me updated instead.",
        "Do not edit anything and keep me posted.",
    ] {
        assert!(requested(s), "{s}");
    }
    for s in [
        "Keep me posted. Do not update me.",
        "Keep me posted, but only report at the end.",
        "Keep me posted. Actually, no updates.",
        "Keep me posted. Do not send me progress updates.",
        "Keep me updated. Stop sending updates.",
        "> Keep me posted.",
        "```text\nKeep me posted.\n```",
    ] {
        assert!(!requested(s), "{s}");
    }
}

#[test]
fn casual_test_recovery_requires_the_original_suite() {
    let result = |s: &str| ToolCall {
        output: Some(s.into()),
        ..Default::default()
    };
    let previous = result("test_a (orders.A.test_a) ... FAIL\ntest_b ... ok");
    assert!(!covers(
        &previous,
        &result("test_a (billing.A.test_a) ... ok\ntest_b ... ok")
    ));
    assert!(!covers(
        &previous,
        &result("test_a (orders.A.test_a) ... ok")
    ));
    assert!(covers(
        &previous,
        &result("test_c ... ok\ntest_b ... ok\ntest_a (orders.A.test_a) ... ok")
    ));
}
