//! Read the active command without flushing buffered output or changing
//! the original operation. A silent provider may be buffering its results.
use super::super::*;

#[cfg(target_os = "linux")]
mod relay;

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

/// The display tail is bounded. Keep just the last complete batch number
/// for each open command, scoped to this attempt. Replaying the spool on
/// rejoin rebuilds the same evidence without caching arbitrary output.
#[derive(Default)]
pub(crate) struct BatchMemory {
    active: HashMap<String, (String, Option<u64>)>,
    commands: HashMap<String, String>,
    #[cfg(target_os = "linux")]
    relay: Option<relay::Relay>,
}

impl BatchMemory {
    pub(crate) fn prepare(&mut self, _request: &str, _reminder: &mut String) {
        #[cfg(target_os = "linux")]
        {
            self.relay = relay::Relay::prepare(_request, _reminder);
        }
    }

    #[cfg(target_os = "linux")]
    fn observed_batch(&mut self, replay: bool) -> Option<u64> {
        let relay = self.relay.as_mut()?;
        if replay && relay.command() != "python3 replay.py" {
            return None;
        }
        let mut active = self.active.keys();
        let id = active.next()?;
        if active.next().is_some() || self.commands.get(id)?.as_str() != relay.command() {
            return None;
        }
        relay.latest(id)
    }

    // Streaming providers can report an open tool before the durable
    // message containing the tool call is complete.
    pub(crate) fn observe_command(&mut self, event: &clarp_kernel::live::Glimpse, cwd: &Path) {
        use clarp_kernel::live::Glimpse;
        if let Glimpse::Tool {
            id,
            name,
            input,
            whole,
            ..
        } = event
        {
            self.commands.remove(id);
            if *whole && let Some(cmd) = casual_updates::replacement::invocation(name, input, cwd) {
                self.commands.insert(id.clone(), cmd.to_owned());
            }
            #[cfg(target_os = "linux")]
            if *whole
                && let Some(relay) = &mut self.relay
                && relay.bind(id, input)
            {
                self.commands.insert(id.clone(), relay.command().to_owned());
            }
        }
        self.observe(event);
    }

    pub(crate) fn open_command(&self, command: &str) -> bool {
        self.commands
            .iter()
            .any(|(id, cmd)| cmd == command && self.active.contains_key(id))
    }

    pub(crate) fn observe(&mut self, event: &clarp_kernel::live::Glimpse) {
        use clarp_kernel::live::Glimpse;
        match event {
            Glimpse::Tool {
                id, call_id, name, ..
            } => {
                self.active.remove(id);
                if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "bash" | "shell" | "exec_command" | "command_execution"
                ) && !call_id.is_empty()
                {
                    self.active.insert(id.clone(), (call_id.clone(), None));
                }
            }
            Glimpse::Output { id, lines, .. } => {
                if let Some((_, last)) = self.active.get_mut(id)
                    && let Some(n) = lines.iter().rev().find_map(|line| completed(line))
                {
                    *last = Some(n);
                }
            }
            Glimpse::Settled { id, .. } | Glimpse::Returned { id, .. } | Glimpse::Done { id } => {
                self.active.remove(id);
                self.commands.remove(id);
            }
            _ => {}
        }
    }

    // The caller also checks that this exact call is still running in
    // the live view, on the original turn, with a matching trace.
    fn latest(&self, call_id: &str) -> Option<u64> {
        let mut matches = self.active.values().filter(|(id, _)| id == call_id);
        let (_, value) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        *value
    }
}

// A reference in a comment or an argument is not a replay invocation.
fn replay_command(call: &ToolCall) -> bool {
    let Some(command) = casual_updates::replacement::foreground_script(&call.name, &call.input)
    else {
        return false;
    };
    matches!(
        command,
        "python3 replay.py"
            | "python replay.py"
            | "python3 -B replay.py"
            | "python3 -u replay.py"
            | "python3 ./replay.py"
            | "./replay.py"
    )
}

// A wrapper can echo the exit status, making the shell's own status a
// poor proxy for the script result. Use it only to identify the call.
fn replay_invocation(call: &ToolCall, cwd: &std::path::Path) -> bool {
    replay_command(call)
        || matches!(
            casual_updates::replacement::invocation(&call.name, &call.input, cwd),
            Some("python3 replay.py" | "python replay.py" | "python3 ./replay.py")
        )
}

fn replay_report(call: &ToolCall) -> Option<String> {
    if !replay_command(call) {
        return None;
    }
    call.ended_at_ms?;
    // A successful asynchronous launch need not be a completed process.
    if call.name.eq_ignore_ascii_case("exec_command")
        || call.input["run_in_background"] == true
        || call.input["background"] == true
    {
        return None;
    }
    Some(
        match call.status {
            ToolStatus::Ok => "The replay command returned successfully.",
            ToolStatus::Error => {
                "The replay command reported an error. I can’t confirm its exit code."
            }
            // Interrupted can mean the provider disconnected before the
            // process reported back. It does not establish a process exit.
            ToolStatus::Interrupted | ToolStatus::Running => return None,
        }
        .into(),
    )
}

impl Actor {
    pub(super) fn casual_progress(
        &mut self,
        expected: TurnId,
        question: &str,
        replay_status: bool,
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
        #[cfg(target_os = "linux")]
        if let Some(running) = self.live.as_mut().filter(|l| l.turn == expected)
            && running.steering.separate.is_none()
            && let Some(trace) = running.trace_id.as_deref().filter(|s| !s.is_empty())
            && self.shown.current_turn_id() == Some(trace)
            && let Some(n) = running
                .batches
                .observed_batch(replay_status || question.to_ascii_lowercase().contains("replay"))
        {
            return Ok(Some(format!("Batch {n} is the latest I’ve seen finish.")));
        }
        let Some(running) = self.live.as_ref().filter(|l| l.turn == expected) else {
            return Ok(None);
        };
        let Some(trace) = running.trace_id.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if replay_status {
            // Read after admission, alongside the note commit. Never let an
            // older completion stand in for a second, as yet unresolved run.
            let owned = |call: &ToolCall| {
                call.turn == expected.0
                    && call.origin.is_user()
                    && call.trace_id.as_deref() == Some(trace)
                    && replay_invocation(call, &self.profile.cwd)
            };
            let mut open = running
                .calls
                .iter()
                .filter(|c| owned(c) && c.status == ToolStatus::Running && c.ended_at_ms.is_none());
            if let Some(call) = open.next() {
                if open.next().is_some() {
                    return Ok(None);
                }
                let last = self
                    .shown
                    .running_output(trace, &call.id)
                    .and_then(|mut lines| {
                        lines
                            .find_map(completed)
                            .or_else(|| running.batches.latest(&call.id))
                    });
                return Ok(Some(match last {
                    Some(n) => format!(
                        "The last replay update I saw was batch {n} finishing. I don’t have a final result yet."
                    ),
                    None => {
                        "I saw the replay start. I haven’t seen a batch finish or a final result yet.".into()
                    }
                }));
            }
            // A provider may have published the complete invocation while
            // still streaming the message that will own the durable call.
            if running.steering.separate.is_none()
                && self.shown.current_turn_id() == Some(trace)
                && [
                    "python3 replay.py",
                    "python replay.py",
                    "python3 ./replay.py",
                ]
                .iter()
                .any(|cmd| running.batches.open_command(cmd))
            {
                return Ok(Some(
                    "I saw the replay start. I don’t have a final result yet.".into(),
                ));
            }
            let page = self.tail_of(32, Which::chat(false).hide_coordination())?;
            let mut calls = page
                .entries
                .iter()
                .filter(|row| row.coordination.is_none())
                .flat_map(|row| {
                    row.tools.iter().chain(match &row.entry {
                        Entry::Tool(call) => Some(call),
                        _ => None,
                    })
                })
                .filter(|c| owned(c));
            let result = calls.next().and_then(replay_report);
            return Ok(result.filter(|_| calls.next().is_none()));
        }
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
        Ok(Some(
            match lines
                .find_map(completed)
                .or_else(|| running.batches.latest(&call.id))
            {
                Some(number) => format!("Batch {number} is the latest I’ve seen finish."),
                None => casual_updates::observation::UNSEEN.into(),
            },
        ))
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

#[test]
fn casual_replay_separates_missing_exit_from_interruption() {
    let mut call = ToolCall {
        name: "bash".into(),
        input: serde_json::json!({"command":"python3 replay.py"}),
        ..ToolCall::default()
    };
    assert!(replay_command(&call));
    call.input = serde_json::json!({"command":"/usr/bin/bash -lc 'python3 replay.py'"});
    assert!(replay_command(&call));
    call.input["background"] = true.into();
    assert!(!replay_command(&call));
    call.input["background"] = false.into();
    assert!(replay_report(&call).is_none());
    call.status = ToolStatus::Ok;
    assert!(replay_report(&call).is_none());
    call.ended_at_ms = Some(22);
    assert!(replay_report(&call).unwrap().contains("successfully"));
    call.status = ToolStatus::Error;
    assert!(replay_report(&call).unwrap().contains("error"));
    call.input =
        serde_json::json!({"command":r#"cd /tmp/work && python3 replay.py 2>&1; echo "EXIT=$?""#});
    call.status = ToolStatus::Ok;
    assert!(replay_invocation(&call, std::path::Path::new("/tmp/work")));
    assert!(!replay_invocation(
        &call,
        std::path::Path::new("/tmp/other")
    ));
    assert!(replay_report(&call).is_none());
    call.input = serde_json::json!({"command":"python3 replay.py"});
    call.status = ToolStatus::Interrupted;
    assert!(replay_report(&call).is_none());
    call.input = serde_json::json!({"command":"echo python3 replay.py"});
    assert!(!replay_command(&call));
}

#[test]
fn casual_batch_survives_output_scroll_but_not_a_new_call() {
    use clarp_kernel::live::Glimpse;
    let mut memory = BatchMemory::default();
    let tool = |id: &str, call: &str| Glimpse::Tool {
        id: id.into(),
        call_id: call.into(),
        name: "Bash".into(),
        input: serde_json::json!({"command":"python3 replay.py"}),
        whole: true,
    };
    let output = |id: &str, lines: Vec<String>| Glimpse::Output {
        id: id.into(),
        total: lines.len() as i64,
        lines,
    };
    memory.observe(&tool("first", "a"));
    memory.observe(&output("first", vec!["Batch 31 complete".into()]));
    memory.observe(&output("first", vec!["ordinary output".into(); 100]));
    memory.observe(&tool("second", "b"));
    memory.observe(&output("second", vec!["Batch 76 complete".into()]));
    assert_eq!(memory.latest("a"), Some(31));
    assert_eq!(memory.latest("b"), Some(76));
    memory.observe(&output(
        "first",
        vec!["Batch 4 done".into(), "Batch 9 failed".into()],
    ));
    assert_eq!(memory.latest("a"), Some(4));
    memory.observe(&Glimpse::Settled {
        id: "first".into(),
        failed: false,
        exit_code: Some(0),
    });
    memory.observe(&output("first", vec!["Batch 12 done".into()]));
    assert_eq!(memory.latest("a"), None);
    memory.observe(&tool("second", "new"));
    assert_eq!(memory.latest("b"), None);
    assert_eq!(memory.latest("new"), None);
}
