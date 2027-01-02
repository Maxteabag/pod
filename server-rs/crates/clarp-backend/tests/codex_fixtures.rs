//! The Codex adapter against what Codex really printed.
//!
//! The first four fixtures are turns recorded from codex-cli 0.167.1 on 15 Nov 2026, started the way
//! the Host starts them (`codex exec --json`, the message on standard input): one that runs a
//! shell command and answers, the next turn of the same thread, one that fails because its
//! model does not exist, and one that was ended by a signal while its command ran. The threads'
//! ids were replaced and two remarks of Codex about the machine's own configuration were taken
//! out; the events, their order and their fields are as they came. When a newer Codex changes
//! its stream, record it again, add it beside these, and keep the old ones.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use clarp_backend::codex::CodexInterpreter;
use clarp_backend::{Interpreter, Signal};
use clarp_kernel::conversation::ToolStatus;
use clarp_kernel::turn::{Activity, RunOutcome};
use clarp_spool::{Entry, Record, ShimEvent};
use serde_json::json;

const THREAD: &str = "00000000-0000-7000-8000-000000000002";

/// Reads a recorded turn the way the Host reads a spool: line by line, then the exit.
fn read(fixture: &str, name: &str, exit: (Option<i32>, Option<i32>)) -> Vec<Signal> {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let recorded = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut interpreter = CodexInterpreter::reading(1, name, None);
    let mut out = Vec::new();
    let mut t = 0;
    for line in recorded.lines() {
        t += 1;
        let entry = Entry::Out(line.to_string());
        interpreter.on_record(&Record { t, entry }, &mut out);
    }
    let gone = Entry::Shim(ShimEvent::Exited {
        code: exit.0,
        signal: exit.1,
    });
    interpreter.on_record(
        &Record {
            t: t + 1,
            entry: gone,
        },
        &mut out,
    );
    // What a turn means for the conversation: what is only shown is looked at by itself.
    out.retain(|signal| !matches!(signal, Signal::Glimpse(_)));
    out
}

#[test]
fn a_real_turn_that_runs_a_command_and_answers() {
    let signals = read("codex-0.167.1-tool.jsonl", "m1", (Some(0), None));
    assert_eq!(
        signals[0],
        Signal::Bound {
            backend_session: THREAD.to_string()
        },
        "Codex names its thread in its first line"
    );
    let calls: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Tool(call) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 2, "the call when it starts and when it ends");
    assert_eq!(
        (
            calls[0].id.as_str(),
            calls[0].name.as_str(),
            calls[0].status
        ),
        ("c-m1-item_0", "shell", ToolStatus::Running)
    );
    assert_eq!(
        calls[0].input["command"],
        "/usr/bin/bash -lc 'echo hello-from-codex'"
    );
    assert_eq!(
        (calls[1].status, calls[1].output.as_deref()),
        (ToolStatus::Ok, Some("hello-from-codex\n"))
    );
    assert!(calls[1].ended_at_ms > Some(calls[1].started_at_ms));
    // What a conversation shows of the call: the cell Codex's own reader makes of it,
    // known by the call, without the shell that was only wrapped around the command.
    assert_eq!(
        calls[0].cell,
        Some(json!({
            "id": "c-m1-item_0", "kind": "command", "title": "Running", "summary": "echo hello-from-codex",
            "status": "running", "lines": [],
        }))
    );
    assert_eq!(
        calls[1].cell,
        Some(json!({
            "id": "c-m1-item_0", "kind": "command", "title": "Ran", "summary": "echo hello-from-codex",
            "status": "ok", "lines": [{ "label": "", "text": "hello-from-codex", "kind": "output" }],
        }))
    );
    let replies: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Reply(reply) => Some((reply.id.as_str(), reply.text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(replies, vec![("r-m1-item_1", "done")]);
    let moves: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Moved(activity) => Some(activity.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        moves,
        vec![
            Activity::Thinking,
            Activity::Tool {
                name: "shell".to_string()
            },
            Activity::Thinking
        ]
    );
    assert!(
        signals.contains(&Signal::Total {
            tokens_in: 87_566,
            tokens_out: 36
        }),
        "what the thread has taken in and given out so far: all of it is this turn's, its first"
    );
    // The next turn of the same thread says the thread's count again, not its own share.
    let resumed = read("codex-0.167.1-resumed.jsonl", "m2", (Some(0), None));
    assert!(
        resumed.contains(&Signal::Total {
            tokens_in: 131_412,
            tokens_out: 57
        }),
        "the thread's count goes on"
    );
    assert_eq!(signals.last(), Some(&Signal::Ended(RunOutcome::Completed)));
}

#[test]
fn the_next_turn_of_a_thread_counts_its_items_from_the_start_again() {
    let first = read("codex-0.167.1-tool.jsonl", "m1", (Some(0), None));
    let second = read("codex-0.167.1-resumed.jsonl", "m2", (Some(0), None));
    assert_eq!(
        second[0],
        Signal::Bound {
            backend_session: THREAD.to_string()
        },
        "the same thread"
    );
    let ids = |signals: &[Signal]| -> Vec<String> {
        signals
            .iter()
            .filter_map(|signal| match signal {
                Signal::Reply(reply) => Some(reply.id.clone()),
                Signal::Tool(call) => Some(call.id.clone()),
                _ => None,
            })
            .collect()
    };
    // Codex called the first turn's command and the second turn's answer both `item_0`.
    assert_eq!(ids(&second), vec!["r-m2-item_0"]);
    assert!(
        ids(&first).iter().all(|id| !ids(&second).contains(id)),
        "in the conversation they are two things with two ids"
    );
    assert_eq!(second.last(), Some(&Signal::Ended(RunOutcome::Completed)));
}

#[test]
fn a_real_turn_that_failed_says_why_and_codexs_remarks_are_not_the_reason() {
    let signals = read("codex-0.167.1-failed.jsonl", "m1", (Some(1), None));
    assert_eq!(
        signals.last(),
        Some(&Signal::Ended(RunOutcome::Failed {
            reason: "The 'no-such-model-zz' model is not supported when using Codex with a ChatGPT account."
                .to_string()
        }))
    );
    assert!(
        !signals.iter().any(|signal| matches!(
            signal,
            Signal::Reply(_) | Signal::Tool(_) | Signal::Notice(_)
        )),
        "nothing of it is put into the conversation by the adapter: the Host says why a turn failed"
    );
}

#[test]
fn a_real_turn_that_was_stopped_leaves_the_command_it_was_running_to_the_host() {
    let signals = read("codex-0.167.1-stopped.jsonl", "m1", (None, Some(15)));
    let calls: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Tool(call) => Some((call.status, call.output.clone().unwrap_or_default())),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        vec![(ToolStatus::Running, String::new())],
        "what becomes of a command that never came back follows from how the turn ended"
    );
    assert_eq!(
        signals.last(),
        Some(&Signal::Ended(RunOutcome::Interrupted {
            reason: "codex was ended by signal 15".to_string()
        }))
    );
}

/// The ids of the live items a turn of this number shows, reading a recorded turn.
fn live_ids(turn: u64, fixture: &str) -> Vec<String> {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let recorded = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut interpreter = CodexInterpreter::reading(turn, &format!("m{turn}"), None);
    let mut out = Vec::new();
    for (t, line) in (1..).zip(recorded.lines()) {
        let entry = Entry::Out(line.to_string());
        interpreter.on_record(&Record { t, entry }, &mut out);
    }
    let id = regex::Regex::new(r#"\bid: "([^"]*)""#).unwrap();
    out.iter()
        .filter(|signal| matches!(signal, Signal::Glimpse(_)))
        .flat_map(|signal| {
            let shown = format!("{signal:?}");
            id.captures_iter(&shown)
                .map(|found| found[1].to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_live_items_of_two_turns_of_a_thread_never_share_an_id() {
    // Both turns begin at `item_0`: without the turn, the second turn's answer took the place
    // of the first turn's command while it was shown. A replay names them as the turn did.
    let first = live_ids(302, "codex-0.167.1-tool.jsonl");
    let second = live_ids(303, "codex-0.167.1-resumed.jsonl");
    assert!(first.iter().any(|id| id == "cx:302:item_0"), "{first:?}");
    assert!(second.iter().any(|id| id == "cx:303:item_0"), "{second:?}");
    assert!(
        first.iter().all(|id| !second.contains(id)),
        "{first:?} {second:?}"
    );
    assert_eq!(live_ids(302, "codex-0.167.1-tool.jsonl"), first);
}

// Captured from codex-cli 0.180.0 exec --json resume with a synthetic Responses
// server. The thread ID was replaced and a model metadata warning omitted.
// Legacy history emitted item_1 and item_2 for one native message. With two
// intentional identical finals it emitted three items, or two on paginated history.
#[test]
fn exec_recovery_keeps_one_reply_per_native_final() {
    use clarp_kernel::live::Glimpse;
    use std::fs;
    let stream = include_str!("fixtures/codex-0.180.0-legacy.jsonl");
    let sessions =
        std::env::temp_dir().join(format!("clarp-codex-recovery-{}", std::process::id()));
    fs::create_dir(&sessions).unwrap();
    let path = sessions.join(format!("rollout-2027-01-02T04-42-40-{THREAD}.jsonl"));
    let start = "2027-01-02T04:42:40Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    // Only fields used from the paired rollout.
    let context = r#"{"type":"turn_context","payload":{"turn_id":"turn-a","model":"demo"}}"#;
    let message = r#"{"type":"event_msg","payload":{"type":"agent_message","phase":"final_answer","message":"The parcel is ready."}}
{"type":"response_item","payload":{"type":"message","id":"msg_test_0","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"The parcel is ready."}]},"metadata":{"retained_source":{"id":{"message_id":"msg_test_0","turn_id":"turn-a"}}}}"#;
    let done = r#"{"timestamp":"2027-01-02T04:42:40.795Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-a","last_agent_message":"The parcel is ready."}}"#;
    let one = [context, message, done].join("\n");
    let reader = || CodexInterpreter::reading(3, "m1", Some(sessions.clone()));
    let feed = |reader: &mut CodexInterpreter, events: &str, at: i64| {
        let mut out = Vec::new();
        for (i, line) in events.lines().enumerate() {
            reader.on_record(
                &Record {
                    t: at + i as i64 * 400,
                    entry: Entry::Out(line.to_owned()),
                },
                &mut out,
            );
        }
        out
    };
    let replies = |out: &[Signal]| {
        let ids = out
            .iter()
            .filter_map(|signal| match signal {
                Signal::Reply(r) => Some(r.id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            out.iter()
                .filter(|s| matches!(s, Signal::Glimpse(Glimpse::Message { .. })))
                .count(),
            ids.len()
        );
        ids
    };
    let run = |history: &str, events: &str| {
        fs::write(&path, history).unwrap();
        let out = feed(&mut reader(), events, start);
        assert_eq!(
            out.iter().filter(|s| matches!(s, Signal::Answered)).count(),
            1
        );
        assert!(out.contains(&Signal::Total {
            tokens_in: 101,
            tokens_out: 7
        }));
        replies(&out)
    };
    let second = message.replace("msg_test_0", "msg_test_1");
    let two = [context, message, &second, done].join("\n");
    let both = ["r-m1-item_1", "r-m1-item_2"];
    assert_eq!(run(&two, stream), both);
    assert_eq!(run(&one.replace(done, ""), stream), both);
    assert_eq!(run(&one.replace("2027-01-02", "2027-01-01"), stream), both);
    let wrong = one.replace(message, &message.replace("turn-a", "turn-b"));
    assert_eq!(run(&wrong, stream), both);
    assert_eq!(
        run(&one, &stream.replacen("final_answer", "commentary", 1)),
        both
    );
    assert_eq!(
        run(&one, &stream.replace("item_", "msg_")),
        both.map(|id| id.replace("item_", "msg_"))
    );
    assert_eq!(run(&one, stream), ["r-m1-item_1"]);
    let final_item = stream.lines().nth(3).unwrap();
    let changed = final_item.replace("ready", "on its way");
    assert_eq!(run(&one, &stream.replace(final_item, &changed)), both);
    let tool = r#"{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"true","exit_code":0,"status":"completed"}}"#;
    let after_tool = stream.replace(
        final_item,
        &format!("{tool}\n{}", final_item.replace("item_2", "item_3")),
    );
    assert_eq!(run(&one, &after_tool), ["r-m1-item_1", "r-m1-item_3"]);
    let three = stream.replace(
        final_item,
        &format!("{final_item}\n{}", final_item.replace("item_2", "item_3")),
    );
    assert_eq!(run(&two, &three), both);
    // A failed turn or a process exit without a completion must release the candidate.
    let unfinished = stream.split_once(r#"{"type":"turn.completed""#).unwrap().0;
    for failed in [true, false] {
        let mut process = reader();
        let mut out = feed(&mut process, unfinished, start);
        assert_eq!(replies(&out), ["r-m1-item_1"]);
        let entry = if failed {
            Entry::Out(r#"{"type":"turn.failed","error":{"message":"failed"}}"#.into())
        } else {
            Entry::Shim(ShimEvent::Exited {
                code: None,
                signal: Some(15),
            })
        };
        process.on_record(
            &Record {
                t: start + 1000,
                entry,
            },
            &mut out,
        );
        assert_eq!(replies(&out), both);
    }

    // A bound agent uses only its own rollout. A mismatch while the candidate
    // is pending must not let that item through, even on process exit.
    let provider =
        |name: &str| json!({"type":"session_meta","payload":{"id":THREAD,"model_provider":name}});
    let own = clarp_backend::own_provider::OwnProvider::new(sessions.to_str().unwrap(), "stand-in")
        .unwrap();
    let private = own.sessions();
    fs::create_dir(&private).unwrap();
    let private_path = private.join(path.file_name().unwrap());
    for halted in [false, true] {
        fs::write(&private_path, format!("{}\n{one}", provider("stand-in"))).unwrap();
        let mut process =
            CodexInterpreter::reading(3, "m1", Some(private.clone())).bound_to(own.clone());
        let mut out = feed(&mut process, unfinished, start);
        if halted {
            fs::write(&private_path, format!("{}\n{one}", provider("other"))).unwrap();
        }
        out.extend(feed(
            &mut process,
            &stream[unfinished.len()..],
            start + 1000,
        ));
        process.on_record(
            &Record {
                t: start + 1100,
                entry: Entry::Shim(ShimEvent::Exited {
                    code: Some(0),
                    signal: None,
                }),
            },
            &mut out,
        );
        assert_eq!(out.contains(&Signal::Halt), halted);
        assert_eq!(out.contains(&Signal::Answered), !halted);
        assert_eq!(replies(&out), ["r-m1-item_1"]);
    }

    // A goal can run several turns in one process. Test both a successful
    // recovery on each turn and the same single answer on two separate turns.
    let next = one
        .replace("turn-a", "turn-b")
        .replace("msg_test_0", "msg_test_1")
        .replace("04:42:40", "04:42:42");
    for recovered in [true, false] {
        let mut process = reader();
        fs::write(&path, &one).unwrap();
        let first = if recovered {
            stream.to_owned()
        } else {
            stream.replace(&format!("{final_item}\n"), "")
        };
        assert_eq!(replies(&feed(&mut process, &first, start)), ["r-m1-item_1"]);
        fs::write(&path, format!("{one}\n{next}")).unwrap();
        let follow = first.split_once('\n').unwrap().1;
        let (follow, expected) = if recovered {
            (
                follow
                    .replace("item_1", "item_3")
                    .replace("item_2", "item_4"),
                "r-m1-item_3",
            )
        } else {
            (follow.replace("item_1", "item_2"), "r-m1-item_2")
        };
        assert_eq!(
            replies(&feed(&mut process, &follow, start + 2000)),
            [expected]
        );
    }
    fs::remove_dir_all(sessions).unwrap();
}

#[test]
fn unconfirmed_finals_log_once_per_reason_without_chat_data() {
    // A fresh process gives each diagnostic its full lifetime. The replay
    // encounters both missing completions and inconclusive matches repeatedly.
    let replay = clarp_child::command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "exec_recovery_keeps_one_reply_per_native_final",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8(replay.stderr).unwrap();
    assert!(replay.status.success(), "{log}");
    let mut lines: Vec<_> = log.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "codexFinalUnconfirmed keeping both replies without a matching rollout completion",
            "codexFinalUnconfirmed rollout completion found, duplicate unconfirmed, keeping both replies",
        ]
    );
}
