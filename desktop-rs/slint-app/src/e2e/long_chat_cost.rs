//! `--check long-chat-cost`: what one update costs the UI thread while a
//! long chat is loaded (CLARP_LONG_CHAT_ROWS, 2000 by default) beside a
//! fleet of 60 agents, and what a reply costs while it streams into it: a
//! code block, a table, a list and prose, each already long. Last, what
//! opening a chat beside it costs (chat_open_cost.rs). Times are the UI
//! thread's CPU, so a loaded machine does not change them much. It prints
//! `perf long-chat` lines and asserts only that the work was done.

use clarp_core::chat_key::Session;
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use clarp_engine::Change;
use serde_json::json;

use super::{Stage, check, control, quiet, run_with_timeout};
use crate::headless::{self, Pacing};
use crate::perf;

const SESSION: &str = "rachel";
const SETTLE: Duration = Duration::from_millis(1500);
const MEASURE: Duration = Duration::from_secs(4);
/// A streamed chunk every 50 ms, about as a backend sends them.
const CHUNK_EVERY: Duration = Duration::from_millis(50);

fn wanted_rows() -> usize {
    std::env::var("CLARP_LONG_CHAT_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
}

/// The median and longest UI-thread CPU time of `runs` calls, in ms.
fn cost(name: &str, runs: usize, mut act: impl FnMut()) {
    let mut took: Vec<f64> = (0..runs)
        .map(|_| {
            let before = perf::thread_cpu();
            act();
            perf::ms(perf::thread_cpu().saturating_sub(before))
        })
        .collect();
    took.sort_by(f64::total_cmp);
    println!("perf long-chat {name}: median {:.2} ms, longest {:.2} ms", took[runs / 2], took[runs - 1]);
}

/// A reply already streamed so far, and the lines still to come.
fn reply(kind: &str) -> (String, Vec<String>) {
    let line = |n: usize| match kind {
        "code" => format!("    let value_{n} = compute({n}, \"step\").await?;\n"),
        "table" => format!("| step {n} | `part_{n}` | {} | {}s | see **notes** {n} |\n", if n.is_multiple_of(2) { "done" } else { "running" }, n * 3),
        "list" => format!("- item {n}: the `build` of part {n} passes and **nothing** else changed there\n"),
        _ => format!("Paragraph {n} says what was found, with `code` and a **point** to make about it.\n\n"),
    };
    let mut text = match kind {
        "code" => "The file:\n\n```rust\n".to_owned(),
        "table" => "The steps:\n\n| step | part | state | time | notes |\n|---|---|---|---|---|\n".to_owned(),
        _ => "What was found:\n\n".to_owned(),
    };
    let held = if kind == "code" { 400 } else { 100 };
    for n in 0..held {
        let _ = write!(text, "{}", line(n));
    }
    (text, (held..held + 400).map(line).collect())
}

fn live(ops: serde_json::Value) -> Result<(), String> {
    control("/__control/live-event", &json!({"session": SESSION, "event": {"server_now_ms": chrono::Utc::now().timestamp_millis(), "ops": ops}}))
}

/// When the measuring began: the UI thread's CPU time, the clock, and how many
/// wakes and frames there had been.
type Begun = (Duration, Instant, usize, usize);

fn stream(kind: &'static str) -> Stage {
    let mut sent = false;
    let started: Rc<RefCell<Option<Begun>>> = Rc::default();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    (kind, Box::new(move |_, _, elapsed| {
        if !sent {
            sent = true;
            let (text, lines) = reply(kind);
            let now = chrono::Utc::now().timestamp_millis();
            let (turn, item) = (format!("t-{kind}"), format!("cx:{kind}"));
            let opened = live(json!([
                {"op": "turn", "conv": "conv-1", "turn": {"turn_id": turn, "status": "running", "started_at_ms": now, "ended_at_ms": null, "worked_ms": null, "tool_count": 0}},
                {"op": "upsert", "conv": "conv-1", "id": item, "kind": "message", "rev": 1, "item": {"id": item, "conv": "conv-1", "turn_id": turn,
                    "kind": "message", "status": "running", "ordinal": 1, "started_at_ms": now, "ended_at_ms": null, "text": text, "phase": "final", "row_id": format!("live-{kind}")}},
            ]));
            check(opened.is_ok(), &format!("a long {kind} reply streams: {opened:?}"));
            let stop = stop.clone();
            std::thread::spawn(move || {
                for (at, line) in lines.iter().enumerate() {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    if let Err(error) = live(json!([{"op": "append", "conv": "conv-1", "id": item, "rev": at + 2, "field": "text", "chunk": line}])) {
                        println!("FAIL a chunk was not sent: {error}");
                        return;
                    }
                    std::thread::sleep(CHUNK_EVERY);
                }
            });
            return false;
        }
        if elapsed < SETTLE {
            return false;
        }
        let mut started = started.borrow_mut();
        let stats = perf::stats();
        let Some((cpu, at, wakes, frames)) = *started else {
            quiet(true);
            *started = Some((perf::thread_cpu(), Instant::now(), stats.wakes.len(), stats.frames.len()));
            return false;
        };
        if at.elapsed() < MEASURE {
            return false;
        }
        quiet(false);
        let seconds = at.elapsed().as_secs_f64();
        let busy = perf::ms(perf::thread_cpu().saturating_sub(cpu)) / seconds;
        let worst = |events: &[perf::Event]| events.iter().map(|e| perf::ms(e.took)).fold(0.0, f64::max);
        let sum = |events: &[perf::Event]| events.iter().map(|e| perf::ms(e.took)).sum::<f64>() / seconds;
        let (wakes, frames) = (&stats.wakes[wakes..], &stats.frames[frames..]);
        println!(
            "perf long-chat stream {kind}: UI thread {busy:.0} ms/s; {} wakes {:.0} ms/s, longest {:.1} ms; {:.1} fps {:.0} ms/s, longest frame {:.1} ms",
            wakes.len(), sum(wakes), worst(wakes), frames.len() as f64 / seconds, sum(frames), worst(frames),
        );
        check(!wakes.is_empty() && !frames.is_empty(), &format!("the {kind} reply was drawn as it streamed"));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        true
    }))
}

/// As many artifacts as the Host lists, each a document of some length.
fn artifacts() -> Stage {
    let mut asked = false;
    ("an agent with many artifacts", Box::new(move |app, _, _| {
        const MANY: usize = 50;
        if !std::mem::replace(&mut asked, true) {
            let now = chrono::Utc::now().timestamp_millis();
            let made: Vec<_> = (0..MANY)
                .map(|n| json!({"artifact_id": format!("many-{n}"), "title": format!("Report {n}"), "type": "document", "session": SESSION,
                    "created_at": now - n as i64, "updated_at": now - n as i64, "content": "A line of the report.\n".repeat(400)}))
                .collect();
            let sent = control("/__control/artifacts", &json!({"artifacts": made, "session": SESSION}));
            check(sent.is_ok(), &format!("the Host has {MANY} artifacts: {sent:?}"));
            return false;
        }
        if app.engine.borrow().artifact_count_for_session(SESSION) < MANY {
            return false;
        }
        cost("one chat row changed, 50 artifacts", 15, || app.refresh(&[Change::Conversation(SESSION.to_owned())]));
        true
    }))
}

/// The Host goes away for two seconds and comes back.
fn reconnect() -> Stage {
    let mut started: Option<(Duration, usize)> = None;
    let mut gone = false;
    let mut back: Option<Instant> = None;
    ("back after an outage", Box::new(move |app, _, elapsed| {
        let Some((cpu, wakes)) = started else {
            quiet(true);
            started = Some((perf::thread_cpu(), perf::stats().wakes.len()));
            let sent = control("/__control/outage", &json!({"seconds": 2}));
            check(sent.is_ok(), &format!("the Host goes away: {sent:?}"));
            return false;
        };
        let engine = app.engine.borrow();
        gone |= !engine.connected();
        let settled = gone && engine.connected() && engine.conversation(SESSION).is_some_and(|c| !c.loading());
        drop(engine);
        if !settled {
            back = None;
            return false;
        }
        if back.get_or_insert_with(Instant::now).elapsed() < SETTLE {
            return false;
        }
        quiet(false);
        let stats = perf::stats();
        let longest = stats.wakes[wakes..].iter().map(|e| perf::ms(e.took)).fold(0.0, f64::max);
        println!(
            "perf long-chat reconnect: UI thread {:.0} ms in {:.1} s, {} wakes, longest {longest:.1} ms",
            perf::ms(perf::thread_cpu().saturating_sub(cpu)), elapsed.as_secs_f64(), stats.wakes.len() - wakes,
        );
        true
    }))
}

pub fn long_chat_cost_check(_out: String) {
    let mut filled = false;
    let mut stages: Vec<Stage> = vec![
        ("ready", Box::new(move |app, _, _| {
            if !app.engine.borrow().conversation(SESSION).is_some_and(|c| !c.loading() && !c.rows().is_empty()) {
                return false;
            }
            if !std::mem::replace(&mut filled, true) {
                let sent = control("/__control/live", &json!({"on": true}))
                    .and_then(|()| control("/__control/rich", &json!({"session": SESSION, "count": wanted_rows()})));
                check(sent.is_ok(), &format!("the Host has a chat of {} rows: {sent:?}", wanted_rows()));
                app.engine.borrow_mut().reconnect();
                return false;
            }
            true
        })),
        ("the whole chat is loaded", Box::new(|app, _, _| {
            let (count, more, loading) = app.engine.borrow().conversation(SESSION).map_or((0, false, true), |c| (c.len(), c.has_more(), c.loading()));
            if loading || count < 100 || !app.engine.borrow().live_items() {
                return false;
            }
            if more && count < wanted_rows() {
                app.engine.borrow_mut().load_older_page(&Session::new(SESSION), 500);
                return false;
            }
            check(count >= wanted_rows(), &format!("{count} rows are loaded"));
            headless::pace(Pacing { partial: true, hz: 60 });
            true
        })),
        ("one update of each kind", Box::new(|app, _, elapsed| {
            if elapsed < SETTLE {
                return false;
            }
            let Some(app) = crate::app().filter(|a| std::ptr::eq(&**a, app)) else { return false };
            let chat = || Change::Conversation(SESSION.to_owned());
            cost("command (pump_now)", 15, || crate::pump_now(&app));
            cost("one chat row changed", 15, || app.refresh(&[chat()]));
            cost("Updates list changed", 15, || app.refresh(&[Change::Updates]));
            cost("roster changed", 15, || app.refresh(&[Change::Roster]));
            cost("window described for remote control", 15, || {
                assert!(crate::window().is_some_and(|w| crate::control::describe(&app, &w) > 0));
            });
            cost("shortcut bar", 15, || {
                crate::with_window(|app, window| crate::commands::show_hints(app, window));
            });
            cost("queue changed", 15, || app.refresh(&[Change::Queue(SESSION.to_owned())]));
            true
        })),
        artifacts(),
        reconnect(),
    ];
    stages.extend(["code", "table", "list", "prose"].map(stream));
    stages.extend(super::chat_open_cost::stages(SESSION));
    run_with_timeout(stages, Duration::from_secs(90));
}
