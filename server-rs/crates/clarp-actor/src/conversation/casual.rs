//! In Casual, a provider's short preamble can become visible for the
//! first time *with* the result that makes it obsolete. Keep the result,
//! including any limitations. Never change the underlying journal.
use super::{Entry, Reply};
use clarp_kernel::conversation::Notice;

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
    let Some(action) = line
        .strip_prefix("i'll run ")
        .or_else(|| line.strip_prefix("i will run "))
    else {
        return false;
    };
    let Some((command, rest)) = action.split_once(" first, then ") else {
        return false;
    };
    let Some(command) = command.strip_prefix('`').and_then(|s| s.strip_suffix('`')) else {
        return false;
    };
    !command.is_empty()
        && command
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b" _./-".contains(&c))
        && rest.split(" and ").all(|step| {
            let Some((verb, object)) = step.split_once(' ') else {
                return false;
            };
            matches!(
                verb,
                "check" | "verify" | "review" | "inspect" | "test" | "refactor"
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
                        )
                })
        })
}

#[test]
fn casual_interrupted_plan_preserves_other_information() {
    assert!(interrupted_plan(
        "I’ll run `python3 replay.py` first, then check the tax logic and verify the refactor."
    ));
    for message in [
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
        Entry::Reply(next)
            if next.turn == reply.turn
                && next.id != reply.id
                && next.trace_id.as_deref() == Some(trace)
                && next.origin.is_user_send()
                && next.tools.is_empty() =>
        {
            let outcome = next.text.to_ascii_lowercase().replace('’', "'");
            let Some(name) = target(&reply.text) else {
                return false;
            };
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
                let subject = format!("{name} {phrase}");
                let object = format!("{phrase} the {name}");
                outcome.split(['.', '!', '?', '\n']).any(|sentence| {
                    let sentence = sentence.trim_start_matches([' ', '*', '-']);
                    [
                        subject.as_str(),
                        &format!("the {subject}"),
                        &format!("i {object}"),
                        &object,
                    ]
                    .iter()
                    .any(|start| {
                        sentence.strip_prefix(*start).is_some_and(|rest| {
                            rest.is_empty() || rest.starts_with([' ', ',', ':'])
                        })
                    })
                })
            })
        }
        _ => false,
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
}
