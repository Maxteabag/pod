//! CLARP_CHECK_PROFILE=release slint-app/tests/check.sh chat-switch
//! What moving about a large fleet costs: 350 agents, three chats of 1,000
//! rows (prose, code, tables, lists, tool calls, cards) opened, measured and
//! switched between, a reply streamed into one of them and the roster read
//! again. `CLARP_CHAT_DIGEST=PATH` writes what every row shows and its
//! height, to compare two builds.
use clarp_core::chat_key::Session;
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::Model;

use super::chat_energy::{ROWS, card, process_cpu, report, session, status};
use super::{Stage, check, control, quiet, run_with_timeout, shot};
use crate::{headless, perf};

const CHATS: usize = 3;
/// The first round is a warm-up and is not counted.
const ROUNDS: usize = 11;
const CHUNKS: usize = 80;
const SNAPSHOTS: usize = 20;
const AGENTS: usize = 350;

fn chat(i: usize) -> String {
    session(1 + i)
}

/// The cards of every chat, with `question` asked by the last one's decision.
fn cards(question: Option<&str>) -> Vec<serde_json::Value> {
    let mut cards: Vec<serde_json::Value> = (0..CHATS).flat_map(|i| card(&chat(i), i)).collect();
    if let (Some(question), Some(last)) = (question, cards.last_mut()) {
        last["title"] = question.into();
        last["decision"]["question"] = question.into();
        last["decision"]["revision"] = 2.into();
        last["updated_at"] = chrono::Utc::now().timestamp_millis().into();
    }
    cards
}

fn seed() -> Result<(), String> {
    control("/__control/live", &json!({"on": true}))?;
    control("/__control/activity", &json!({"working": 0, "jobs": 0}))?;
    for i in 0..CHATS {
        control(
            "/__control/rich",
            &json!({"session": chat(i), "count": ROWS, "stamp_step": 1}),
        )?;
    }
    control("/__control/artifacts", &json!({"artifacts": cards(None)}))
}

/// What a row shows and how tall it is, a line per row.
fn digest(app: &crate::App, out: &mut String) {
    let Some(rows) = app.active_messages() else {
        return;
    };
    for row in rows.iter() {
        let _ = write!(
            out,
            "{}|{}|{}|{}|{}|{}|{}|{}|{:?}|",
            row.id,
            row.author,
            row.stamp,
            row.day,
            row.meta,
            row.activity_label,
            row.expanded,
            row.can_open_panel,
            app.measured_height(&row.id).0,
        );
        for b in row.blocks.iter() {
            let cells: Vec<String> = b
                .rows
                .iter()
                .flat_map(|r| r.cells.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>())
                .collect();
            let marks: Vec<String> = b.code_marks.iter().map(|m| format!("{m:?}")).collect();
            let columns: Vec<i32> = b.columns.iter().collect();
            let _ = write!(
                out,
                "[{}:{}:{}:{}:{:?}:{:?}:{marks:?}:{cells:?}:{columns:?}]",
                b.kind, b.level, b.plain, b.language, b.text, b.styled
            );
        }
        for t in row.tools.iter() {
            let _ = write!(
                out,
                "<{}:{}:{}:{:?}>",
                t.name, t.summary, t.status, t.detail
            );
        }
        for a in row.artifacts.iter() {
            let _ = write!(out, "({}:{}:{})", a.id, a.kind, a.title);
        }
        out.push('\n');
    }
}

/// One open or switch: until the first frame with every row, and the CPU
/// spent `SETTLE` after the click.
struct Move {
    at: Instant,
    ui: Duration,
    process: Duration,
}

fn shows(app: &crate::App, target: &str, count: usize) -> bool {
    app.active_session() == target
        && app.active_messages().is_some_and(|rows| {
            rows.row_count() == count
                && rows
                    .row_data(count - 1)
                    .is_some_and(|r| r.id == format!("{target}-{}", ROWS - 1).as_str())
        })
}

fn measured(app: &crate::App) -> bool {
    let (known, missing) = app.measured_height("").1;
    known > 0 && missing == 0
}

/// Opens each chat, reads all of it and waits until every row is measured.
fn first_opens(out: Rc<RefCell<String>>, dir: String) -> Stage {
    let mut next = 0;
    let mut opened: Option<Move> = None;
    let mut asked = false;
    let mut samples: [Vec<f64>; 2] = Default::default();
    (
        "first opens, measured",
        Box::new(move |app, window, _| {
            let target = chat(next);
            let Some(started) = &opened else {
                opened = Some(Move {
                    at: Instant::now(),
                    ui: perf::thread_cpu(),
                    process: process_cpu(),
                });
                window.invoke_chat_chosen(target.as_str().into());
                return false;
            };
            let (held, loading) = app
                .engine
                .borrow()
                .conversation(&target)
                .map_or((0, true), |c| (c.len(), c.loading()));
            if loading || held == 0 {
                return false;
            }
            if held < ROWS {
                if !std::mem::replace(&mut asked, true) {
                    app.engine
                        .borrow_mut()
                        .load_older_page(&Session::new(&target), ROWS - held);
                }
                return false;
            }
            let shown = app.active_messages().map_or(0, |rows| rows.row_count());
            if shown < 100 || !shows(app, &target, shown) || !measured(app) {
                return false;
            }
            samples[0].push(perf::ms(started.at.elapsed()));
            samples[1].push(perf::ms(process_cpu() - started.process));
            println!(
                "perf {target}: {shown} rows measured, UI thread {:.1} ms",
                perf::ms(perf::thread_cpu() - started.ui)
            );
            digest(app, &mut out.borrow_mut());
            shot(&dir, &format!("chat-{next}"));
            (opened, asked) = (None, false);
            next += 1;
            if next == CHATS {
                report("first open, all measured", &mut samples[0]);
                report("first open CPU, all measured", &mut samples[1]);
            }
            next == CHATS
        }),
    )
}

/// Goes round the three chats, each already read and measured.
fn round_trips(out: Rc<RefCell<String>>) -> Stage {
    const SETTLE: Duration = Duration::from_millis(280);
    let mut next = 0;
    let mut moving: Option<Move> = None;
    let painted: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
    let mut samples: [Vec<f64>; 4] = Default::default();
    (
        "three chats in turn",
        Box::new(move |app, window, _| {
            if let Some(started) = &moving {
                if started.at.elapsed() < SETTLE {
                    return false;
                }
                let Some((wall, ui)) = painted.take() else {
                    return false;
                };
                headless::after_draw(None);
                if next >= CHATS {
                    samples[0].push(wall);
                    samples[1].push(ui);
                    samples[2].push(perf::ms(perf::thread_cpu() - started.ui));
                    samples[3].push(perf::ms(process_cpu() - started.process));
                }
                if next >= CHATS * (ROUNDS - 1) {
                    check(
                        measured(app),
                        &format!("{} is back with its heights", chat(next % CHATS)),
                    );
                    digest(app, &mut out.borrow_mut());
                }
                moving = None;
                next += 1;
                if next == CHATS * ROUNDS {
                    for (label, values) in [
                        "switch wall",
                        "switch UI CPU to paint",
                        "switch UI CPU settled",
                        "switch CPU settled",
                    ]
                    .into_iter()
                    .zip(&mut samples)
                    {
                        report(label, values);
                    }
                    return true;
                }
                return false;
            }
            let target = chat(next % CHATS);
            let result = painted.clone();
            let (at, ui) = (Instant::now(), perf::thread_cpu());
            moving = Some(Move {
                at,
                ui,
                process: process_cpu(),
            });
            headless::after_draw(Some(Box::new(move || {
                let Some(app) = crate::app() else { return };
                let count = app.active_messages().map_or(0, |rows| rows.row_count());
                if result.get().is_none() && count >= 100 && shows(&app, &target, count) {
                    result.set(Some((
                        perf::ms(at.elapsed()),
                        perf::ms(perf::thread_cpu() - ui),
                    )));
                }
            })));
            window.invoke_chat_chosen(chat(next % CHATS).as_str().into());
            false
        }),
    )
}

/// A reply of `CHUNKS` chunks written into the last chat.
fn stream(name: &'static str, open: &'static str, line: fn(usize) -> String) -> Stage {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut before: Option<(Duration, Duration, usize)> = None;
    (
        name,
        Box::new(move |_, _, _| {
            let target = chat(CHATS - 1);
            let Some((ui, process, frames)) = before else {
                let live = move |ops: serde_json::Value| {
                    control(
                        "/__control/live-event",
                        &json!({"session": target,
                "event": {"server_now_ms": chrono::Utc::now().timestamp_millis(), "ops": ops}}),
                    )
                };
                let now = chrono::Utc::now().timestamp_millis();
                let mut text = open.to_owned();
                text.extend((0..60).map(line));
                let started = live(json!([
                    {"op": "turn", "conv": "conv-1", "turn": {"turn_id": name, "status": "running", "started_at_ms": now, "ended_at_ms": null, "worked_ms": null, "tool_count": 0}},
                    {"op": "upsert", "conv": "conv-1", "id": name, "kind": "message", "rev": 1, "item": {"id": name, "conv": "conv-1", "turn_id": name,
                        "kind": "message", "status": "running", "ordinal": 1, "started_at_ms": now, "ended_at_ms": null, "text": text, "phase": "final", "row_id": format!("live-{name}")}},
                ]));
                check(started.is_ok(), &format!("{name} streams: {started:?}"));
                before = Some((
                    perf::thread_cpu(),
                    process_cpu(),
                    perf::stats().frames.len(),
                ));
                let done = done.clone();
                std::thread::spawn(move || {
                    for at in 0..CHUNKS {
                        let sent = live(
                            json!([{"op": "append", "conv": "conv-1", "id": name, "rev": at + 2, "field": "text", "chunk": line(60 + at)}]),
                        );
                        if let Err(error) = sent {
                            println!("FAIL a chunk was not sent: {error}");
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    let _ = live(
                        json!([{"op": "turn", "conv": "conv-1", "turn": {"turn_id": name, "status": "completed",
                    "started_at_ms": now, "ended_at_ms": now + 1000, "worked_ms": 1000, "tool_count": 0}}]),
                    );
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
                return false;
            };
            if !done.load(std::sync::atomic::Ordering::Acquire) {
                return false;
            }
            let drawn = perf::stats().frames.len() - frames;
            check(
                drawn > CHUNKS / 2,
                &format!("{name} was drawn as it streamed ({drawn} frames)"),
            );
            println!(
                "perf {name} per chunk: UI CPU={:.2}ms CPU={:.2}ms",
                perf::ms(perf::thread_cpu() - ui) / CHUNKS as f64,
                perf::ms(process_cpu() - process) / CHUNKS as f64
            );
            true
        }),
    )
}

/// An agent somewhere in the fleet changes, so the Host's roster is read.
fn snapshots() -> Stage {
    let mut next = 0;
    let mut asked: Option<Move> = None;
    let mut samples: [Vec<f64>; 2] = Default::default();
    (
        "roster snapshots",
        Box::new(move |app, _, _| {
            let agent = session(50 + next * 7);
            let words = format!("Snapshot {next} read");
            let Some(started) = &asked else {
                asked = Some(Move {
                    at: Instant::now(),
                    ui: perf::thread_cpu(),
                    process: process_cpu(),
                });
                let sent = control(
                    "/__control/agent",
                    &json!({"session": agent, "set": {"last_message": words}}),
                );
                check(sent.is_ok(), &format!("agent changed: {sent:?}"));
                return false;
            };
            if started.at.elapsed() < Duration::from_millis(280)
                || app
                    .engine
                    .borrow()
                    .roster()
                    .find(&agent)
                    .is_none_or(|a| a.last_message != words)
            {
                return false;
            }
            samples[0].push(perf::ms(perf::thread_cpu() - started.ui));
            samples[1].push(perf::ms(process_cpu() - started.process));
            asked = None;
            next += 1;
            if next == SNAPSHOTS {
                report("snapshot UI CPU", &mut samples[0]);
                report("snapshot CPU", &mut samples[1]);
            }
            next == SNAPSHOTS
        }),
    )
}

/// The last chat's decision changes while another chat is open: back in
/// the chat, its row (far off screen) has the height of the new card.
fn changed_while_away() -> Stage {
    let question = "Ship it, now that every step has passed and the report is written? ".repeat(8);
    let mut step = 0;
    let mut before = 0.0;
    (
        "a card that changed while away",
        Box::new(move |app, window, _| {
            let card = format!("choice-{}", CHATS - 1);
            let height = || {
                let row = app
                    .active_messages()?
                    .iter()
                    .find(|r| r.artifacts.iter().any(|a| a.id == card.as_str()))?;
                app.measured_height(&row.id).0.filter(|_| measured(app))
            };
            match step {
                0 => {
                    let Some(held) = height() else { return false };
                    before = held;
                    window.invoke_chat_chosen(chat(0).as_str().into());
                }
                1 => {
                    if !shows(
                        app,
                        &chat(0),
                        app.active_messages().map_or(0, |rows| rows.row_count()),
                    ) {
                        return false;
                    }
                    let sent = control(
                        "/__control/artifacts",
                        &json!({"artifacts": cards(Some(&question))}),
                    );
                    check(sent.is_ok(), &format!("the card changed: {sent:?}"));
                }
                2 => {
                    if !app
                        .engine
                        .borrow()
                        .artifacts_for_session(&chat(CHATS - 1))
                        .iter()
                        .any(|a| a["decision"]["question"] == question.as_str())
                    {
                        return false;
                    }
                    window.invoke_chat_chosen(chat(CHATS - 1).as_str().into());
                }
                _ => {
                    if app.active_session() != chat(CHATS - 1) {
                        return false;
                    }
                    let Some(held) = height() else { return false };
                    check(
                        held > before + 10.0,
                        &format!("the changed card was measured again ({before} to {held})"),
                    );
                    return true;
                }
            }
            step += 1;
            false
        }),
    )
}

pub(super) fn run(out: String) {
    let mut seeded = false;
    let mut ready = None;
    let text: Rc<RefCell<String>> = Rc::default();
    let written = text.clone();
    let stages: Vec<Stage> = vec![
        (
            "a large fleet",
            Box::new(move |app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                if !std::mem::replace(&mut seeded, true) {
                    quiet(true);
                    headless::pace(headless::Pacing {
                        partial: true,
                        hz: 0,
                    });
                    let result = seed();
                    check(result.is_ok(), &format!("seeded {CHATS} chats: {result:?}"));
                    app.engine.borrow_mut().reconnect();
                    return false;
                }
                let engine = app.engine.borrow();
                if !engine.live_items()
                    || engine.roster().agents().len() < AGENTS
                    || !(0..CHATS).all(|i| engine.artifact_count_for_session(&chat(i)) == 2)
                {
                    return false;
                }
                ready.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3)
            }),
        ),
        first_opens(text.clone(), out),
        round_trips(text),
        stream("prose", "What was found:\n\n", |n| {
            format!(
                "Paragraph {n} says what was found, with `code` and a **point** to make about it.\n\n"
            )
        }),
        stream("code", "The file:\n\n```rust\n", |n| {
            format!("    let value_{n} = compute({n}, \"step\").await?;\n")
        }),
        snapshots(),
        (
            "what was shown",
            Box::new(move |_, _, _| {
                println!(
                    "perf peak RSS {:.1} MB",
                    status(std::path::Path::new("/proc/self/status"), "VmHWM:") as f64 / 1024.0
                );
                if let Ok(path) = std::env::var("CLARP_CHAT_DIGEST") {
                    let saved = std::fs::write(path, written.borrow().as_bytes());
                    check(
                        saved.is_ok(),
                        &format!("saved what every row shows: {saved:?}"),
                    );
                }
                true
            }),
        ),
        changed_while_away(),
    ];
    run_with_timeout(stages, Duration::from_secs(60));
}
