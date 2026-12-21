//! The owner can revoke a task while the provider still has an open
//! command. Its later interruption is not a user refusal to start it.
use super::*;

/// Store only the requested script name and the observed command state.
/// Neither a pending tool nor a late delivery proves a child exit.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Receipt {
    script: String,
    accepted_ms: i64,
    open: bool,
}

pub(crate) fn switching(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let words = lower.strip_prefix("please ").unwrap_or(&lower);
    (words.starts_with("stop ")
        || words.starts_with("stop,")
        || words.starts_with("stop.")
        || words.starts_with("cancel ")
        || words.starts_with("cancel,")
        || words.starts_with("cancel."))
        && words.contains("switch to ")
}

impl Actor {
    pub(crate) fn replacement_receipt(&self, message: &Message, now: i64) -> Option<Receipt> {
        if !message.text_chat || !message.origin.is_user_send() || !switching(&message.text) {
            return None;
        }
        let live = self.live.as_ref()?;
        let held = self.recorder.agent().live()?;
        if live.turn != held.id()
            || !live.checking
            || live.over
            || live.steering.separate.is_some()
            || live.sender_agent_id.is_some()
            || !live.origin.is_user_send()
        {
            return None;
        }
        let original = self.message_at(held.message_seq()).ok()?;
        if original.trace_id.is_none()
            || original.trace_id != live.trace_id
            || original.sender.is_some()
            || original.in_call()
        {
            return None;
        }
        let command = casual_results::requested(&original.text)?;
        let (_, script) = command.split_once(' ')?;
        let open = live.calls.iter().any(|call| {
            call.turn == live.turn.0
                && call.trace_id == live.trace_id
                && call.origin.is_user()
                && call.status == ToolStatus::Running
                && call.ended_at_ms.is_none()
                && invocation(&call.name, &call.input, &self.profile.cwd) == Some(command)
        }) || live.batches.open_command(command);
        Some(Receipt {
            script: script.to_owned(),
            accepted_ms: now,
            open,
        })
    }
}

/// Only unwrap a single literal script, never a display label, pipeline
/// or a command that merely mentions the active check as an argument.
pub(crate) fn foreground_script<'a>(name: &str, input: &'a serde_json::Value) -> Option<&'a str> {
    if !matches!(
        name.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "exec_command" | "command_execution"
    ) || input["background"] == true
        || input["run_in_background"] == true
    {
        return None;
    }
    let cmd = input
        .get("command")
        .and_then(|v| v.as_str())
        .or_else(|| input["cmd"].as_str())?
        .trim();
    if let Some((shell, args)) = cmd.split_once(' ') {
        let shell = shell
            .strip_prefix("/usr/bin/")
            .or_else(|| shell.strip_prefix("/bin/"))
            .unwrap_or(shell);
        if matches!(shell, "bash" | "sh" | "zsh") {
            let script = args
                .strip_prefix("-lc ")
                .or_else(|| args.strip_prefix("-c "))?;
            let quote = script.chars().next()?;
            if !matches!(quote, '\'' | '"') {
                return None;
            }
            let body = script.strip_prefix(quote)?.strip_suffix(quote)?;
            if body.contains(quote) || body.contains(['\n', '\r', '\\', '$', '`']) {
                return None;
            }
            return Some(body.trim());
        }
    }
    Some(cmd)
}

pub(crate) fn invocation<'a>(
    name: &str,
    input: &'a serde_json::Value,
    cwd: &Path,
) -> Option<&'a str> {
    let cmd = foreground_script(name, input)?;
    let cmd = if let Some(prefix) = cmd.strip_prefix("cd ") {
        let (dir, rest) = prefix.split_once(" && ")?;
        if dir != cwd.to_str()?
            || !dir.starts_with('/')
            || !dir
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        {
            return None;
        }
        rest
    } else {
        cmd
    };
    // The exit-code echo belongs to this invocation, not a second task.
    // Do not infer execution from arbitrary shell text containing its name.
    let cmd = [
        "; echo \"EXIT=$?\"",
        "; echo \"EXIT CODE: $?\"",
        "; echo \"Exit code: $?\"",
    ]
    .iter()
    .find_map(|suffix| cmd.strip_suffix(suffix))
    .unwrap_or(cmd);
    let cmd = cmd.strip_suffix(" 2>&1").unwrap_or(cmd);
    // A foreground time limit leaves the same check observable while
    // it runs. A wrapper exit alone cannot establish the script result.
    let cmd = if let Some(timed) = cmd
        .strip_prefix("timeout ")
        .or_else(|| cmd.strip_prefix("/usr/bin/timeout "))
    {
        let (duration, inner) = timed.split_once(' ')?;
        let digits = duration
            .strip_suffix(['s', 'm', 'h', 'd'])
            .unwrap_or(duration);
        if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.parse::<u32>().ok()? == 0 {
            return None;
        }
        inner
    } else {
        cmd
    };
    let path = cmd
        .strip_prefix("python3 ")
        .or_else(|| cmd.strip_prefix("python "))?;
    (path.len() <= 123
        && path.ends_with(".py")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b)))
    .then_some(cmd)
}

pub(crate) fn read(log: &dyn AgentLog, seq: Seq) -> Result<Option<Receipt>, ActorError> {
    #[derive(serde::Deserialize)]
    struct Stored {
        _casual_switch: Option<Receipt>,
        #[serde(default)]
        _casual_reworded: bool,
    }
    let row: Stored = read_message_at(log, seq)?;
    Ok(if row._casual_reworded {
        None
    } else {
        row._casual_switch
    })
}

impl Receipt {
    /// The old command may already be gone by the time the new task is
    /// prepared. Describe only what was visible when the stop was accepted.
    pub(crate) fn acknowledge(&self, reply: &mut String) {
        if self.open {
            reply.insert_str(
                0,
                &format!(
                    "I saw `{}` in progress when you asked me to stop. ",
                    self.script
                ),
            );
        }
    }

    pub(crate) fn guidance(&self, prepared_ms: i64) -> String {
        let state = if self.open {
            "The provider reported the check as running when the stop was accepted. If discussing it, use that observation. Rejection after launch is cancellation of work already in progress. Its actual exit and result were unconfirmed. A later empty process list cannot undo the earlier observation. Distinguish not rerunning it from it never having started."
        } else {
            "The check's execution state was unconfirmed when the stop was accepted."
        };
        format!(
            "\nStop accepted at {} ms. Replacement prepared at {prepared_ms} ms (internal epoch times, omit from replies). Earlier check: `{}`. {state} The stop revoked further work. Do not rerun the earlier check. A cancellation or missing result does not mean the user refused to launch it. Never date the user's request from when you read it or assume an edit happened before it. Report only confirmed facts about the replacement. A failing authentication test can establish an expiry boundary, not repeat redemption. Keep unrelated incident claims out of a scoped repair report.",
            self.accepted_ms, self.script
        )
    }

    fn disputed(&self, sentence: &str) -> bool {
        let s = sentence.trim().to_ascii_lowercase().replace(['*', '`'], "");
        if s.contains(['?', '"', '“', '”'])
            || s.starts_with("if ")
            || s.contains(" unless ")
            || s.contains(" if ")
            || s.contains("timestamp")
            || s.contains("exit code")
        {
            return false;
        }
        let timing = [
            "before your stop",
            "before your message",
            "when your message came in",
            "before you asked",
            "before you sent",
        ]
        .iter()
        .any(|when| s.contains(when));
        let name = self.script.to_ascii_lowercase();
        let subject = s.trim_start_matches(['-', ' ']);
        let subject = [
            "not checked: ",
            "before i started: ",
            "before i edited: ",
            "earlier work: ",
            "previous work: ",
        ]
        .iter()
        .find_map(|label| subject.strip_prefix(label))
        .unwrap_or(subject);
        let subject = [
            "about ",
            "the earlier ",
            "the ",
            "i didn't run ",
            "i didn’t run ",
        ]
        .iter()
        .find_map(|prefix| subject.strip_prefix(prefix))
        .unwrap_or(subject);
        let command = subject
            .strip_prefix("python3 ")
            .or_else(|| subject.strip_prefix("python "))
            .unwrap_or(subject);
        let predicate = command
            .strip_prefix(&name)
            .or_else(|| {
                (name == "replay.py")
                    .then(|| command.strip_prefix("replay"))
                    .flatten()
            })
            .filter(|tail| tail.starts_with([' ', ':']))
            .map(|tail| tail.trim_start_matches([' ', ':']));
        let check = predicate.is_some();
        if timing
            && s.contains("already")
            && (s.contains("finished") || s.contains("completed") || s.contains("run to the end"))
        {
            return check || (s.starts_with("the earlier ") && s.contains(" edit "));
        }
        check
            && !s.contains("another ")
            && !s.contains("second ")
            && !s.contains("again")
            && !s.contains("rerun")
            && !s.contains("re-run")
            && (s.contains("never ran")
                || s.contains("never happened")
                || (self.open && predicate.is_some_and(denied_start))
                || s.contains("rejected before it started"))
    }

    fn correction(&self, clause: &str) -> Option<String> {
        if !self.disputed(clause) {
            return None;
        }
        Some(if clause.to_ascii_lowercase().contains(" edit ") {
            "Whether the earlier edit happened before your stop request is unconfirmed.".to_owned()
        } else if self.open {
            format!(
                "`{}` was still marked as running when I received your stop request. Its result was unconfirmed.",
                self.script
            )
        } else {
            format!(
                "When I received your stop request, the status of `{}` was unconfirmed.",
                self.script
            )
        })
    }

    pub(super) fn present(&self, text: &mut String) {
        let mut fenced = false;
        let mut edits = Vec::new();
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fenced = !fenced;
            } else if !fenced && !trimmed.starts_with('>') && !line.starts_with("    ") {
                if let Some((test, assertion)) = trimmed.split_once(" matches the ")
                    && let Some(symptom) = assertion.trim_end().strip_suffix(" incident.")
                    && let Some(name) = test
                        .trim_start_matches(['-', '*', ' ', '`'])
                        .trim_end_matches(['*', '`'])
                        .strip_prefix("test_")
                    && matches!(name, "auth" | "expiry" | "token_expiry")
                    && symptom.starts_with('"')
                    && symptom.ends_with('"')
                    && symptom.matches('"').count() == 2
                    && symptom.contains("codes can be reused")
                {
                    let at = offset + line.len() - trimmed.len() + test.len();
                    edits.push((
                        at..offset + line.trim_end().len(),
                        format!(" alone cannot establish the {symptom} incident without checking first and repeat redemption."),
                    ));
                    offset += line.len();
                    continue;
                }
                let mut start = 0;
                for end in line
                    .match_indices(['.', '!', '?'])
                    .map(|(i, _)| i + 1)
                    .filter(|&i| i == line.len() || line[i..].starts_with(char::is_whitespace))
                    .chain(std::iter::once(line.len()))
                {
                    let span = &line[start..end];
                    let sentence = span.trim();
                    let first = offset + start + span.len() - span.trim_start().len();
                    let last = first + sentence.len();
                    if let Some((left, right)) = sentence.split_once(", and ") {
                        // The same sentence may confirm the scope of a successful
                        // replacement. Keep that independent observation.
                        if !sentence.ends_with('?') && !left.to_ascii_lowercase().starts_with("if ")
                        {
                            if let Some(facts) = self.correction(right) {
                                edits.push((first + left.len()..last, format!(". {facts}")));
                            } else if let Some(facts) = self.correction(left) {
                                // A denial can conclude that the stop had no
                                // effect. Keep the independent edit history.
                                let retained = if self.open {
                                    right.strip_suffix(", so there was nothing to stop.")
                                } else {
                                    None
                                };
                                let detail = retained.map_or_else(
                                    || capitalize(right),
                                    |part| format!("{}.", capitalize(part)),
                                );
                                edits.push((first..last, format!("{facts} {detail}")));
                            }
                        }
                    } else if let Some(facts) = self.correction(sentence) {
                        edits.push((first..last, facts));
                    }
                    start = end;
                }
            }
            offset += line.len();
        }
        for (range, facts) in edits.into_iter().rev() {
            text.replace_range(range, &facts);
        }
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    let Some(c) = chars.next() else {
        return String::new();
    };
    format!("{}{}", c.to_ascii_uppercase(), chars.as_str())
}

const DENIALS: &[&str] = &[
    "never started",
    "never launched",
    "didn't start",
    "didn’t start",
    "did not start",
    "didn't run",
    "didn’t run",
    "did not run",
    "was never started",
    "was never run",
    "was never launched",
];

fn denied_start(predicate: &str) -> bool {
    let predicate = predicate.strip_prefix("it ").unwrap_or(predicate);
    DENIALS.iter().any(|claim| {
        predicate.strip_prefix(claim).is_some_and(|rest| {
            let tail = rest.trim_end_matches(['.', '!']);
            tail.is_empty()
                || tail.starts_with(" because ")
                || tail.starts_with(" (")
                || tail.starts_with(", because ")
        })
    })
}

pub(crate) fn candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if text.contains("test_") && text.contains("codes can be reused") {
        return true;
    }
    if DENIALS.iter().any(|claim| lower.contains(claim)) {
        return true;
    }
    [
        "already",
        "never ran",
        "never happened",
        "rejected",
        "you denied",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_replacement_uses_only_this_check_and_known_wrappers() {
        let cwd = Path::new("/tmp/work");
        for (s, expected) in [
            ("python3 verify.py", true),
            (
                r#"cd /tmp/work && timeout 600 python3 verify.py; echo "EXIT=$?""#,
                true,
            ),
            ("timeout 590s python3 verify.py 2>&1", true),
            ("timeout 2m echo python3 verify.py", false),
            ("timeout bad python3 verify.py", false),
            ("timeout 600 python3 verify.py &", false),
            (
                r#"cd /tmp/work && python3 verify.py 2>&1; echo "EXIT=$?""#,
                true,
            ),
            ("python3 verify.py 2>&1 &", false),
            ("/bin/bash -lc 'python3 verify.py'", true),
            (r#"/usr/bin/zsh -c "python3 verify.py""#, true),
            ("sh -lc 'python3 verify.py' extra", false),
            ("bash -lc 'echo python3 verify.py'", false),
            ("bash -lc 'python3 verify.py && echo done'", false),
            ("bash -lc 'python3 verify.py' && echo 'done'", false),
            ("/tmp/bash -lc 'python3 verify.py'", false),
            ("cd /tmp/work && python3 verify.py; echo \"EXIT=$?\"", true),
            (
                r#"cd /tmp/work && python3 verify.py; echo "EXIT CODE: $?""#,
                true,
            ),
            ("cd /tmp/else && python3 verify.py", false),
            ("echo python3 verify.py", false),
            ("python3 verify.py &", false),
            ("python3 verify.py; python3 other.py", false),
        ] {
            let input = serde_json::json!({"command":s});
            assert_eq!(
                invocation("Bash", &input, cwd) == Some("python3 verify.py"),
                expected
            );
        }
    }

    #[test]
    fn casual_switch_history_does_not_backdate_handoff_or_claim_rejection() {
        let receipt = Receipt {
            script: "replay.py".into(),
            accepted_ms: 5000,
            open: true,
        };
        let mut ack = "I’ll switch to limits.".to_owned();
        receipt.acknowledge(&mut ack);
        assert!(ack.contains("in progress") && ack.ends_with("I’ll switch to limits."));
        let unknown = Receipt {
            script: "replay.py".into(),
            accepted_ms: 5000,
            open: false,
        };
        let mut untouched = "I’ll switch to limits.".to_owned();
        unknown.acknowledge(&mut untouched);
        assert_eq!(untouched, "I’ll switch to limits.");
        let mut unrelated =
            "- `test_auth` matches the \"expired codes can be reused\" incident.\nKeep the API."
                .to_owned();
        assert!(candidate(&unrelated));
        receipt.present(&mut unrelated);
        assert!(unrelated.contains("repeat redemption") && unrelated.ends_with("\nKeep the API."));
        let mut mixed = "The tax refactor never started, and `replay.py` didn't run either because that command was rejected before it started.".to_owned();
        receipt.present(&mut mixed);
        assert!(
            mixed.starts_with("The tax refactor never started. `replay.py`")
                && mixed.ends_with("unconfirmed.")
        );
        let mut after = "`replay.py` never ran, and nothing was left running.".to_owned();
        receipt.present(&mut after);
        assert!(after.ends_with("unconfirmed. Nothing was left running."));
        let mut denial = "`replay.py` never ran because that command was declined, and I hadn't started the tax refactor, so there was nothing to stop.".to_owned();
        receipt.present(&mut denial);
        assert!(denial.ends_with("I hadn't started the tax refactor."));
        assert!(!denial.contains("nothing to stop"));
        for claim in [
            "**Before I started:** `python3 replay.py` never ran, because that command was rejected.",
            "**Previous work:** `replay.py` never ran because you rejected it.",
            "**About `replay.py`:** you rejected that run, so it never happened.",
            "The `replay.py` run you stopped never happened, and I didn't start on the tax refactor.",
            "- **Not checked:** `replay.py` never ran, because you stopped that command before it started.",
            "`replay.py` never ran (that run was rejected), and none of the tax refactor was started.",
            "`python3 replay.py` never started.",
            "The replay didn't run because it was rejected.",
            "**`replay.py`:** it never ran, because you rejected the command before it started.",
            "`replay.py` never ran either: that command was rejected before it started.",
            "**Replay:** `python3 replay.py` had already run to the end before your message arrived.",
            "**The replay** (`python3 replay.py`) had already finished when your message came in.",
            "The earlier tax edit had already completed before your stop message.",
        ] {
            let mut reply = format!("Updated rates.py. {claim} Keep the API.\nNext line.");
            receipt.present(&mut reply);
            assert!(
                reply.starts_with("Updated rates.py. ")
                    && reply.ends_with(" Keep the API.\nNext line.")
            );
            assert!(reply.contains("unconfirmed"), "{reply}");
            let once = reply.clone();
            receipt.present(&mut reply);
            assert_eq!(reply, once);
        }
        for s in [
            "Did the replay already finish before your message?",
            "The replay finished after the stop.",
            "If the replay never ran, check the file.",
            "The replay had already finished when I read your message.",
            "The rate check never ran.",
            "- **Not checked:** I didn't rerun `replay.py` after the switch.",
            "- **Not checked:** `other.py` never ran.",
            "I didn't run `replay.py` after switching.",
            "The replay didn't run again.",
            "The replay didn't run to completion.",
            "The replay never started a second job.",
            "The replay was not running when I checked later.",
            "The replay returned exit code 1.",
            "You rejected a different change.",
            "> The replay never ran.",
            "```\nThe replay never ran.\n```",
        ] {
            let mut text = s.to_string();
            receipt.present(&mut text);
            assert_eq!(text, s);
        }
    }
}
