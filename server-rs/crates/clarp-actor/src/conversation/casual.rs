//! In Casual, a provider's short preamble can become visible for the
//! first time *with* the result that makes it obsolete. Keep the result,
//! including any limitations. Never change the underlying journal.
use super::{Entry, Reply};
use clarp_kernel::conversation::Notice;

/// A direct answer and its owner message commit in one batch. The
/// answer closes only that question. Its summary is read from the
/// committed pair even when the question is outside the requested page.
pub(super) fn answer_end(
    log: &dyn clarp_ports::log::AgentLog,
    row: &super::Versioned,
) -> Result<Option<clarp_kernel::conversation::TurnEnd>, crate::ActorError> {
    let Entry::Note(note) = &row.entry else {
        return Ok(None);
    };
    let Some(id) = note.id.strip_prefix("casual-reply-") else {
        return Ok(None);
    };
    let Some(trace) = note.trace_id.as_ref().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(question) = log.find(id)? else {
        return Ok(None);
    };
    if question.kind != clarp_kernel::journal::kind::MESSAGE
        || question.turn.is_some()
        || note.text.trim().is_empty()
    {
        return Ok(None);
    }
    #[derive(serde::Deserialize)]
    struct DirectQuestion {
        #[serde(flatten)]
        message: clarp_kernel::conversation::Message,
        #[serde(rename = "_casual_received_ms")]
        received: Option<i64>,
        #[serde(rename = "_casual_answered_ms")]
        answered: Option<i64>,
        #[serde(rename = "_casual_contract")]
        pending: Option<crate::casual_contract::Pending>,
    }
    let DirectQuestion {
        message,
        received,
        answered,
        pending,
    } = serde_json::from_slice(&question.body)
        .map_err(|why| crate::ActorError::Corrupt(why.to_string()))?;
    if message.id != id
        || message.trace_id != note.trace_id
        || !message.origin.is_user()
        || !message.text_chat
        || message.in_call()
        || message.sender.is_some()
    {
        return Ok(None);
    }
    let seq = row.revision / super::REVISION_STEP;
    if let Some(pending) = pending {
        let Some(receipt) = log.find(&format!("casual-await-{id}"))? else {
            return Ok(None);
        };
        if pending.question != id
            || pending.trace != *trace
            || answered.is_some()
            || receipt.kind != clarp_kernel::journal::kind::AGENT_NOTE
            || question.seq.checked_add(1) != Some(receipt.seq)
            || receipt.seq >= seq
            || !matches!(Entry::from_item(&receipt), Ok(Some(Entry::Note(n))) if n.turn == 0 && n.trace_id == note.trace_id)
        {
            return Ok(None);
        }
    } else if question.seq.checked_add(1) != Some(seq)
        || question.ts_ms.saturating_add(1) != row.ts_ms
    {
        return Ok(None);
    }
    // Earlier journals don't have a receive time. Never invent a duration.
    let ended_at_ms = answered.unwrap_or(row.ts_ms);
    let started_at_ms = received.filter(|at| *at <= ended_at_ms);
    Ok(Some(clarp_kernel::conversation::TurnEnd {
        id: format!("end-{}", note.id),
        turn: note.turn,
        closes: note.id.clone(),
        trace_id: Some(trace.clone()),
        status: if note.text == crate::casual_contract::UNVERIFIED {
            "failed"
        } else {
            "completed"
        }
        .into(),
        started_at_ms,
        ended_at_ms,
        tool_count: 0,
        note_count: 0,
        never_ran: None,
        replaced_by: None,
        model: None,
        tokens_in: None,
        tokens_out: None,
        context_tokens: None,
        cost_micros: None,
        provider_usage: Vec::new(),
        cost_so_far: None,
        total: None,
        limits: None,
        reason: None,
        kind: None,
    }))
}

/// Only a single, unqualified plan to run a check. Preserve independent
/// observations, caveats, and any request for authorization.
fn target(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('.');
    if text.len() > 180 || text.contains(['\n', '\r', '?', '!', ';', ':', ',', '.']) {
        return None;
    }
    let lower = text.to_ascii_lowercase().replace('’', "'");
    let action = ["i'll ", "i will ", "let me "]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))?;
    let object = ["run ", "start ", "check ", "try "]
        .iter()
        .find_map(|prefix| action.strip_prefix(prefix))?;
    let (name, rest) = object.split_once(" first").unwrap_or((object, ""));
    let name = name.strip_prefix("the ").unwrap_or(name);
    if !matches!(
        name,
        "replay" | "tests" | "test suite" | "checks" | "build" | "suite"
    ) {
        return None;
    }
    if !rest.is_empty()
        && (!(rest.starts_with(" and wait for ")
            || rest.starts_with(" and use ")
            || rest.starts_with(" before "))
            || rest.split_whitespace().any(|w| {
                matches!(
                    w,
                    "but"
                        | "because"
                        | "unless"
                        | "without"
                        | "only"
                        | "never"
                        | "not"
                        | "if"
                        | "until"
                        | "must"
                        | "failed"
                        | "passed"
                        | "hold"
                        | "pause"
                        | "skip"
                        | "stop"
                        | "keep"
                        | "avoid"
                        | "cannot"
                        | "can't"
                        | "don't"
                        | "won't"
                )
            }))
    {
        return None;
    }
    Some(name.to_owned())
}

pub fn announcement(text: &str) -> bool {
    target(text).is_some()
}

fn check_subject(text: &str) -> bool {
    matches!(text, "the tests" | "the replay" | "the build" | "the check")
        || text
            .strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .is_some_and(|c| {
                !c.trim().is_empty()
                    && c.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
            })
}

// A check may have started before the first visible sentence. Only a
// promise to wait and report can expire here. Keep facts and conditions.
fn waiting_for_check(text: &str) -> bool {
    let wait = text
        .strip_suffix(" before reporting the result")
        .or_else(|| text.strip_suffix(" before reporting the results"))
        .or_else(|| text.strip_suffix(" and report the result"))
        .or_else(|| text.strip_suffix(" and report the results"))
        .unwrap_or(text);
    [" to exit", " to finish", " to complete"]
        .iter()
        .any(|end| wait.strip_suffix(end).is_some_and(check_subject))
}

/// A short future-only command and follow-up can be promoted to a
/// final reply when the user cuts a turn. Keep reports and caveats.
pub(super) fn interrupted_plan(text: &str) -> bool {
    if announcement(text) {
        return true;
    }
    if text.len() > 240 || text.contains(['\n', '\r', '?', ';', ':', '!']) {
        return false;
    }
    let line = text
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase()
        .replace('’', "'");
    let Some(promise) = line
        .strip_prefix("i'll ")
        .or_else(|| line.strip_prefix("i will "))
    else {
        return false;
    };
    if let Some(wait) = promise.strip_prefix("wait for ") {
        return waiting_for_check(wait);
    }
    let Some(action) = promise.strip_prefix("run ") else {
        return false;
    };
    // A tool-only preamble may be promoted as the first displayed
    // answer precisely when a new message has interrupted its command.
    if let Some(cmd) = [
        " and wait for it to exit",
        " and wait for its exit",
        " and wait for its exit status",
        " and wait for its exit code",
        " and wait for the exit status",
        " and wait for the exit code",
        " and wait for it to finish",
        " and wait for the result",
        " and wait for the results",
    ]
    .iter()
    .find_map(|suffix| action.strip_suffix(suffix))
    {
        return check_subject(cmd.strip_prefix("only ").unwrap_or(cmd));
    }
    let Some((command, rest)) = action.split_once(" first, then ") else {
        return false;
    };
    let command = match command {
        "the replay" | "the tests" | "the checks" | "the build" => command,
        other => match other.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
            Some(command) => command,
            None => return false,
        },
    };
    let rest = rest
        .strip_prefix("use the results to ")
        .or_else(|| rest.strip_prefix("use its results to "))
        .unwrap_or(rest);
    // In “implement and test the cache” both verbs take the same
    // object. Keep all the usual checks for qualifications and findings.
    let rest = rest
        .strip_prefix("implement and ")
        .filter(|tail| tail.starts_with("test ") || tail.starts_with("verify "))
        .unwrap_or(rest);
    !command.is_empty()
        && command
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b" _./-".contains(&c))
        && rest.split(" and ").all(|step| {
            let step = step
                .strip_prefix("use the replay to ")
                .or_else(|| step.strip_prefix("use its results to "))
                .or_else(|| step.strip_prefix("use the results to "))
                .unwrap_or(step);
            let Some((verb, object)) = step.split_once(' ') else {
                return false;
            };
            matches!(
                verb,
                "check" | "verify" | "review" | "inspect" | "test" | "refactor" | "implement"
            ) && !object.is_empty()
                && object.split_whitespace().all(|word| {
                    word.bytes().all(|c| c.is_ascii_alphabetic())
                        && !matches!(
                            word,
                            "if" | "unless"
                                | "until"
                                | "only"
                                | "without"
                                | "but"
                                | "because"
                                | "never"
                                | "not"
                                | "failed"
                                | "passed"
                                | "requires"
                                | "needs"
                                | "must"
                                | "is"
                                | "was"
                                | "has"
                                | "cannot"
                                | "blocked"
                                | "pending"
                                | "error"
                                | "unavailable"
                        )
                })
        })
}

/// Only a final standalone activity description can expire on a hard
/// switch. Keep any estimate or finding in the preceding sentences.
pub(super) fn pending_activity(text: &str) -> Option<usize> {
    if text.len() > 512 || text.contains(['\n', '\r', '\x60', '"', '“', '”', '>']) {
        return None;
    }
    let start = text.rfind(". ").map_or(0, |index| index + 1);
    let lower = text[start..]
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase()
        .replace('’', "'");
    if start > 0 && interrupted_plan(text[start..].trim()) {
        return Some(start);
    }
    let (action, reading) = lower.split_once(" while i ")?;
    if !matches!(
        action,
        "running it"
            | "i'm running it"
            | "running the check"
            | "running the tests"
            | "running the replay"
            | "i'm running the replay"
            | "i'm running the tests"
    ) {
        return None;
    }
    let (verb, object) = reading.split_once(' ')?;
    if matches!(verb, "read" | "review" | "inspect" | "check")
        && matches!(
            object,
            "the code" | "the source" | "the tests" | "the docs" | "the files"
        )
    {
        Some(start)
    } else {
        None
    }
}

#[test]
fn casual_switch_retires_activity_without_losing_a_finding() {
    let finding = "The rate window resets at 60 seconds.";
    for tail in [
        "Running it while I read the code.",
        "I’m running the replay while I inspect the tests.",
        "I’ll run the checks first, then verify the patch.",
    ] {
        assert_eq!(
            pending_activity(&format!("{finding} {tail}")),
            Some(finding.len())
        );
    }
    assert_eq!(
        pending_activity("Running it while I read the code."),
        Some(0)
    );
    for keep in [
        "Running it while I read the code failed.",
        "Running it while I read the code. The tax test failed.",
        "Running it while I read the code?",
        "> Running it while I read the code.",
        "I am not running it while I inspect the source.",
        "The output was: Running it while I read the code.",
    ] {
        assert_eq!(pending_activity(keep), None);
    }
}

#[test]
fn casual_interrupted_plan_preserves_other_information() {
    assert!(interrupted_plan(
        "I’ll wait for `replay.py` to exit before reporting the result."
    ));
    assert!(interrupted_plan("I will wait for the build to finish."));
    assert!(interrupted_plan(
        "I’ll run only `python3 check.py` and wait for its exit."
    ));
    assert!(interrupted_plan(
        "I’ll run only `python3 check.py` and wait for its exit status."
    ));
    assert!(!interrupted_plan(
        "I’ll run only `python3 check.py` and wait for its exit if you approve."
    ));
    assert!(interrupted_plan(
        "I’ll run only `python3 replay.py` and wait for it to exit."
    ));
    assert!(interrupted_plan(
        "I'll run `make check` and wait for the result."
    ));
    assert!(!interrupted_plan(
        "I will run the tests if approved and wait for the result."
    ));
    assert!(!interrupted_plan(
        "I’ll run `make` and wait for it to exit. The previous build failed."
    ));
    assert!(interrupted_plan(
        "I’ll run `python3 replay.py` first, then inspect the tax calculation and use the replay to check the refactor."
    ));
    assert!(interrupted_plan(
        "I’ll run the replay first, then use its results to check the refactor."
    ));
    assert!(interrupted_plan(
        "I’ll run `make` first, then use the results to verify the change."
    ));
    assert!(!interrupted_plan(
        "I’ll run the tests first, then use the results to verify the change if approved."
    ));
    assert!(interrupted_plan(
        "I’ll run `python3 replay.py` first, then check the tax logic and verify the refactor."
    ));
    assert!(interrupted_plan(
        "I’ll run the replay first, then implement and test the Redis cache API."
    ));
    assert!(interrupted_plan(
        "I will run the checks first, then implement and verify the storage layer."
    ));
    for message in [
        "I’ll wait for the build to finish if approved.",
        "I’ll wait for the build to finish. The tests failed.",
        "I’ll wait for the build to finish before editing.",
        "I’ll wait for the vendor to finish.",
        "I’ll run the replay first, then implement and test the cache if approved.",
        "I’ll run the replay first, then implement and test the cache. The database is unavailable.",
        "I’ll run the replay first, then implement and test the cache and preserve a backup.",
        "I’ll run the replay first, then implement and test the cache. Are writes approved?",
        "The invoice calculation uses integer division.",
        "I’ll run `python3 replay.py` first, then check the tax logic if you approve.",
        "I’ll run `make` first, then check the logs. The build failed.",
        "I’ll run `make` first, then check the logs and keep the release on hold.",
    ] {
        assert!(!interrupted_plan(message));
    }
}

/// A later answer can settle an earlier announcement only within the
/// same owner request. A provider can report a failed check while its
/// own turn still ends successfully.
pub(super) fn superseded(reply: &Reply, later: &Entry) -> bool {
    let Some(trace) = reply.trace_id.as_deref().filter(|s| !s.is_empty()) else {
        return false;
    };
    match later {
        Entry::Notice(n) => {
            n.turn == Some(reply.turn)
                && n.code == Notice::TURN_FAILED
                && n.trace_id.as_deref() == Some(trace)
        }
        Entry::Reply(next) => {
            target(&reply.text).is_some_and(|name| launch_failed_for(reply, &name, next))
        }
        _ => false,
    }
}

fn failed_to_launch(name: &str, result: &str) -> bool {
    let mut fenced = false;
    let outcome = result.to_ascii_lowercase().replace('’', "'");
    outcome.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        if fenced || line.starts_with('>') {
            return false;
        }
        line.split_inclusive(['.', '!', '?']).any(|sentence| {
            if sentence.ends_with('?') || sentence.contains(" if ") || sentence.contains(" unless ")
            {
                return false;
            }
            let sentence = sentence
                .trim_end_matches(['.', '!'])
                .trim_start_matches([' ', '*', '-']);
            let subject = sentence
                .strip_prefix("the ")
                .unwrap_or(sentence)
                .strip_prefix(name)
                .and_then(|s| s.strip_prefix(' '));
            let action = sentence.strip_prefix("i ").unwrap_or(sentence);
            let boundary = |rest: &str| rest.is_empty() || rest.starts_with([' ', ',', ':']);
            [
                "couldn't start",
                "could not start",
                "failed to start",
                "couldn't run",
                "could not run",
                "didn't start",
                "did not start",
                "unable to start",
                "unable to run",
                "couldn't launch",
                "failed to launch",
            ]
            .iter()
            .any(|phrase| {
                subject
                    .and_then(|s| s.strip_prefix(*phrase))
                    .is_some_and(boundary)
                    || action
                        .strip_prefix(*phrase)
                        .and_then(|s| s.strip_prefix(" the "))
                        .and_then(|s| s.strip_prefix(name))
                        .is_some_and(boundary)
            })
        })
    })
}

/// A mixed answer is still an answer. Only the leading, unqualified
/// announcement can be removed. Keep the owner's instructions verbatim.
pub(super) fn mixed_announcement(text: &str) -> Option<(String, &str)> {
    if !text.trim_start().starts_with(['I', 'i', 'L', 'l']) {
        return None;
    }
    let (first, rest) = text.split_once('.')?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let name = target(first)?;
    let rest = rest.trim_start();
    if rest.is_empty()
        || ["only if ", "if ", "unless ", "provided ", "once approved"]
            .iter()
            .any(|prefix| {
                rest.get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            })
    {
        return None;
    }
    Some((name, rest))
}

pub(super) fn launch_failed_for(reply: &Reply, name: &str, next: &Reply) -> bool {
    reply.trace_id.as_deref().is_some_and(|s| !s.is_empty())
        && next.turn == reply.turn
        && next.id != reply.id
        && next.trace_id == reply.trace_id
        && next.origin.is_user_send()
        && next.tools.is_empty()
        && failed_to_launch(name, &next.text)
}

/// Replace the earlier live text before it can be promoted to a final
/// answer. The stored reply is projected independently by the reader.
pub(crate) fn revise_live(
    hub: &mut clarp_kernel::live::Hub,
    trace: Option<&str>,
    previous: &str,
    result: &str,
    now: i64,
    events: &mut Vec<serde_json::Value>,
) {
    let Some(trace) = trace.filter(|s| !s.is_empty()) else {
        return;
    };
    let Some((id, text)) = hub.casual_message(trace, previous) else {
        return;
    };
    let Some((name, keep)) = mixed_announcement(text) else {
        return;
    };
    if failed_to_launch(&name, result) {
        let patch = serde_json::json!({"text": keep});
        let id = id.to_owned();
        events.extend(hub.patch(&id, &patch, Some(trace), now));
    }
}

/// Keep the reason a command could not start. The name of an internal
/// executable is useful in diagnostics, but adds no user action here.
pub(crate) fn plain_failure(text: &mut String) {
    if !text.contains("codex-code-mode-host") {
        return;
    }
    let lower = text.to_ascii_lowercase().replace('’', "'");
    if ![
        "missing ",
        "not found",
        "no such file",
        "unavailable",
        "couldn't start",
        "could not start",
        "failed to start",
    ]
    .iter()
    .any(|p| lower.contains(p))
    {
        return;
    }
    *text = text
        .replace(
            "the execution environment is missing `codex-code-mode-host`",
            "a required program is missing",
        )
        .replace("`codex-code-mode-host`", "the required program")
        .replace("codex-code-mode-host", "the required program");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_preserves_observations_and_binds_the_later_failure() {
        for text in [
            "I’ll run the replay first and wait for it to finish before drafting the plan.",
            "I’ll run the replay first and use the failures to plan the rollout and rollback.",
            "I'll run the tests.",
        ] {
            assert!(announcement(text), "{text}");
        }
        for text in [
            "I’ll run the replay. Hold release until it passes.",
            "I’ll run it only if approved, then check.",
            "I’ll run it only if approved.",
            "I’ll run the tests first and wait for approval before editing if safe.",
            "I’ll check the docs.",
            "I’ll run it but tax failed.",
            "The provisional plan is ready.",
            "I’ll run the tests: 4 failures.",
        ] {
            assert!(!announcement(text), "{text}");
        }
        let reply = Reply {
            id: "first".into(),
            text: "I’ll run the replay first.".into(),
            turn: 7,
            trace_id: Some("owner".into()),
            ..Reply::default()
        };
        let mut next = Reply {
            id: "next".into(),
            text: "The replay couldn’t start.".into(),
            ..reply.clone()
        };
        assert!(superseded(&reply, &Entry::Reply(next.clone())));
        next.text = "The build couldn’t start.".into();
        assert!(!superseded(&reply, &Entry::Reply(next.clone())));
        next.text = "If the replay couldn’t start, check the setup.".into();
        assert!(!superseded(&reply, &Entry::Reply(next.clone())));
        next.text = "The replay couldn’t start.".into();
        next.trace_id = Some("other".into());
        assert!(!superseded(&reply, &Entry::Reply(next.clone())));
        next.trace_id = reply.trace_id.clone();
        next.turn = 8;
        assert!(!superseded(&reply, &Entry::Reply(next)));
    }

    #[test]
    fn casual_launch_failure_keeps_the_provisional_answer() {
        let mut text="The replay couldn’t start because the execution environment is missing `codex-code-mode-host`.\n\nProvisional plan.".to_owned();
        plain_failure(&mut text);
        assert_eq!(
            text,
            "The replay couldn’t start because a required program is missing.\n\nProvisional plan."
        );
        let mut discussion = "Explain `codex-code-mode-host`.".to_owned();
        plain_failure(&mut discussion);
        assert_eq!(discussion, "Explain `codex-code-mode-host`.");
    }

    #[test]
    fn casual_mixed_launch_keeps_hold_and_requires_the_matching_result() {
        let hold = "Keep exports offline and pause the rollout.";
        let reply = Reply {
            id: "one".into(),
            text: format!("I’ll run the replay. {hold}"),
            turn: 10,
            trace_id: Some("owner".into()),
            ..Reply::default()
        };
        let (name, keep) = mixed_announcement(&reply.text).unwrap();
        assert_eq!(keep, hold);
        let mut next = Reply {
            id: "two".into(),
            text: "The replay couldn’t start.".into(),
            ..reply.clone()
        };
        assert!(launch_failed_for(&reply, &name, &next));
        assert!(!superseded(&reply, &Entry::Reply(next.clone())));
        next.trace_id = Some("other".into());
        assert!(!launch_failed_for(&reply, &name, &next));
        for text in [
            "The replay couldn’t start?",
            "The build couldn’t start.",
            "If the replay couldn’t start, check setup.",
            "The replay could not start if the file was missing.",
            "> The replay could not start.",
            "```\nThe replay could not start.\n```",
        ] {
            assert!(!failed_to_launch(&name, text), "{text}");
        }
        for text in [
            "I’ll run the replay only if approved. Keep exports offline.",
            "I’ll run the replay. Only if approved.",
            "I’ll check the docs. Keep exports offline.",
            "The replay is complete. Keep exports offline.",
        ] {
            assert!(mixed_announcement(text).is_none(), "{text}");
        }
    }
}
