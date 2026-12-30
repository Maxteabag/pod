//! Build the synthetic journal for tools/bench-log-poll.py, exclusively in a fresh directory.
use std::path::Path;

use clarp_kernel::agent::Command;
use clarp_kernel::conversation::{Entry, Message, Reply, ToolCall, ToolStatus, TurnEnd};
use clarp_kernel::journal::{Incoming, Recorder, kind};
use clarp_kernel::spoken::{Line, LineState};
use clarp_kernel::turn::{Admission, Origin, RunOutcome};
use clarp_ports::log::{LogEngine, NewItem};
use clarp_store_sqlite::SqliteEngine;

const ROWS: u64 = 200_000;

// Deterministic, moderately compressible output with a mix of identifiers and whitespace.
fn text(mut seed: u64, size: usize) -> String {
    let mut out = String::with_capacity(size);
    for _ in 0..size {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        out.push(b"0123456789abcdefghijklmnopqr    "[(seed >> 59) as usize] as char);
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args_os().nth(1).ok_or("missing scratch path")?;
    std::fs::create_dir(&dir)?;
    let log = SqliteEngine::new().open(
        Path::new(&dir),
        clarp_codec::standard_set("zstd").ok_or("codec")?,
    )?;
    let mut journal = Recorder::open(log)?;
    let mut n = 0u64;
    let mut goal_written = false;
    let mut now = 1_700_000_000_000;
    while journal.last_seq() + 24 <= ROWS {
        n += 1;
        now += 240_000;
        // Exactly one native goal in the tail. Older pages are ordinary turns.
        let goal = !goal_written && journal.last_seq() >= ROWS - 46;
        goal_written |= goal;
        let peer = !goal && n.is_multiple_of(4);
        let origin = if goal {
            Origin::NativeGoal
        } else if peer {
            Origin::Agent {
                agent_id: "synthetic-peer".into(),
            }
        } else {
            Origin::User
        };
        let id = if goal {
            format!("native-goal-{n}")
        } else {
            format!("u-{n}")
        };
        let message = Message {
            id: id.clone(),
            text: if goal { String::new() } else { text(n, 160) },
            origin: origin.clone(),
            trace_id: Some(format!("trace-{n}")),
            ..Message::default()
        };
        let turn = journal
            .accept_message(
                Incoming {
                    key: Some(id),
                    body: serde_json::to_vec(&message)?,
                    origin: origin.clone(),
                    admission: if goal {
                        Admission::Background
                    } else {
                        Admission::Queue
                    },
                    coordination: peer.then(|| "synthetic-peer".into()),
                    user_word: false,
                },
                now,
            )?
            .turn
            .ok_or("duplicate")?;
        assert_eq!(turn.0, n);
        let mut batch = journal.batch();
        batch
            .command(Command::TurnStarted { turn }, now + 1)
            .map_err(|e| format!("{e:?}"))?;
        for step in 1..=3 {
            let reply = format!("r-{n}-{step}");
            let id = format!("call-{n}-{step}");
            let at = now + step as i64 * 100;
            batch.item(
                Entry::Reply(Reply {
                    id: reply.clone(),
                    turn: n,
                    text: text(n * 10 + step, 250),
                    tools: vec![id.clone()],
                    origin: origin.clone(),
                    ..Reply::default()
                })
                .to_item(at)?,
            );
            let mut call = ToolCall {
                id,
                turn: n,
                name: "shell".into(),
                input: serde_json::json!({"command":text(n+step, 96)}),
                started_at_ms: at,
                reply: Some(reply),
                origin: origin.clone(),
                ..ToolCall::default()
            };
            batch.item(Entry::Tool(call.clone()).to_item(at)?);
            call.status = ToolStatus::Ok;
            call.ended_at_ms = Some(at + 50);
            call.output = Some(text(n * 100 + step, 2500));
            batch.item(Entry::Tool(call).to_item(at + 50)?);
        }
        let id = format!("r-{n}-final");
        batch.item(
            Entry::Reply(Reply {
                id: id.clone(),
                turn: n,
                text: text(n, 700),
                origin,
                ..Reply::default()
            })
            .to_item(now + 400)?,
        );
        if n.is_multiple_of(10) {
            let line = Line {
                id: format!("s-{n}"),
                turn: n,
                reply: id.clone(),
                text: text(n, 100),
                state: LineState::Spoken,
                queued_at_ms: now + 400,
                ended_at_ms: Some(now + 410),
                ..Line::default()
            };
            batch.item(
                NewItem::new(kind::LINE, now + 410, serde_json::to_vec(&line)?).keyed(line.id),
            );
        }
        if n.is_multiple_of(6) {
            let waiting = serde_json::json!({"waiting":[{"key":id, "by":"check"}]});
            batch.item(
                NewItem::new(
                    kind::AFTERTHOUGHTS,
                    now + 420,
                    serde_json::to_vec(&waiting)?,
                )
                .keyed(kind::AFTERTHOUGHTS_KEY),
            );
        }
        batch
            .command(
                Command::TurnEnded {
                    turn,
                    outcome: RunOutcome::Completed,
                },
                now + 500,
            )
            .map_err(|e| format!("{e:?}"))?;
        let mut end = TurnEnd::of(batch.agent().last().ok_or("no turn")?, &id).ok_or("no end")?;
        end.tool_count = 3;
        batch.item(Entry::TurnEnd(end).to_item(now + 500)?);
        batch.commit()?;
        if goal {
            println!("goal={n}");
        }
    }
    assert!(goal_written);
    let mut batch = journal.batch();
    for _ in batch.log().last_seq()?..ROWS {
        batch.item(unseen(now + 510));
    }
    batch.commit()?;
    assert_eq!(journal.last_seq(), ROWS);
    println!("turns={n}");
    Ok(())
}

fn unseen(at: i64) -> NewItem {
    NewItem::new(kind::AFTERTHOUGHTS, at, br#"{"waiting":[]}"#.to_vec())
        .keyed(kind::AFTERTHOUGHTS_KEY)
}
