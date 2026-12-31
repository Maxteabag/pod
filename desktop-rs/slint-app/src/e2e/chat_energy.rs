//! CLARP_CHECK_PROFILE=release slint-app/tests/check.sh chat-energy
//! Time the first populated paint and the first paint with all rows. The
//! explorer opens a 100-row tail. Ask for the rest immediately after that
//! paint, without including the stage driver's 100 ms poll in either time.
//!
//! The idle stages say what a window nobody touches costs per second: the
//! wakes of its event loop (the stage driver's own ten left out), those of
//! the threads beside it, and CPU. The fake Host has remote control on.
use clarp_core::chat_key::Session;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::Model;

use super::{Stage, check, control, quiet, run_with_timeout};
use crate::{headless, perf, platform::desktop};

pub(super) const ROWS: usize = 1000;
const CHATS: usize = 20;

thread_local! {
    static RECORDING: Cell<u32> = const { Cell::new(0) };
    static MEASURING: Cell<u32> = const { Cell::new(0) };
}

pub(crate) fn recording_tick() {
    RECORDING.with(|n| n.set(n.get() + 1));
}

pub(crate) fn measurement_tick() {
    MEASURING.with(|n| n.set(n.get() + 1));
}

/// What the process has spent so far.
#[derive(Clone, Copy)]
struct Spent {
    at: Instant,
    frames: u64,
    recordings: u32,
    measurements: u32,
    loop_wakes: u64,
    thread_wakes: u64,
    ui: Duration,
    process: Duration,
}

impl Spent {
    fn now() -> Self {
        Self {
            at: Instant::now(),
            frames: headless::frames_drawn(),
            recordings: RECORDING.get(),
            measurements: MEASURING.get(),
            loop_wakes: headless::loop_wakes(),
            thread_wakes: thread_wakes(),
            ui: perf::thread_cpu(),
            process: process_cpu(),
        }
    }
}

/// User and system time of every thread.
#[cfg(windows)]
pub(super) fn process_cpu() -> Duration {
    Duration::from_nanos(crate::platform::diagnostics::cpu_time(false).unwrap_or_default() as u64 * 100)
}

#[cfg(unix)]
pub(super) fn process_cpu() -> Duration {
    // SAFETY: getrusage fills the zeroed struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    let part = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    part(usage.ru_utime) + part(usage.ru_stime)
}

/// One `/proc` status field, a number.
pub(super) fn status(path: &std::path::Path, field: &str) -> u64 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix(field)?.split_whitespace().next()?.parse().ok()))
        .unwrap_or(0)
}

/// How often the threads beside the UI thread slept and were woken.
fn thread_wakes() -> u64 {
    let ui = std::process::id().to_string();
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else { return 0 };
    tasks
        .flatten()
        .filter(|task| task.file_name().to_string_lossy() != ui)
        .map(|task| status(&task.path().join("status"), "voluntary_ctxt_switches:"))
        .sum()
}

fn idle(name: &'static str, focused: bool, shown: bool, seconds: u64) -> Stage {
    let mut start: Option<Spent> = None;
    let mut driven = 0;
    (
        name,
        Box::new(move |_, window, elapsed| {
            let Some(before) = start else {
                if driven == 0 {
                    driven = 1;
                    desktop::headless_focus(focused);
                    desktop::set_shown(window, shown);
                    check(desktop::window_focused() == focused, name);
                }
                // What the change of focus itself asks for is over by then.
                if elapsed >= Duration::from_millis(500) {
                    driven = 0;
                    start = Some(Spent::now());
                }
                return false;
            };
            driven += 1;
            if before.at.elapsed() < Duration::from_secs(seconds) {
                return false;
            }
            let after = Spent::now();
            let took = after.at.duration_since(before.at).as_secs_f64();
            println!(
                "perf {name} {took:.3}s recording={} measurement={} frames={} loop-wakes={:.1}/s thread-wakes={:.1}/s UI-CPU={:.2}ms/s CPU={:.2}ms/s",
                after.recordings - before.recordings,
                after.measurements - before.measurements,
                after.frames - before.frames,
                (after.loop_wakes - before.loop_wakes).saturating_sub(driven) as f64 / took,
                (after.thread_wakes - before.thread_wakes) as f64 / took,
                perf::ms(after.ui - before.ui) / took,
                perf::ms(after.process - before.process) / took,
            );
            true
        }),
    )
}

pub(super) fn session(i: usize) -> String {
    format!("agent-{}", 20 + i)
}

/// A report and an answered decision, both made at the chat's middle row.
pub(super) fn card(chat: &str, i: usize) -> [serde_json::Value; 2] {
    let at = 1_789_459_200_000_i64 + 501_000;
    [
        json!({"session":chat,"artifact_id":format!("doc-{i}"),"type":"document",
            "title":"Report","content":"## Results\nAll steps passed.","created_at":at,"updated_at":at}),
        json!({"session":chat,"artifact_id":format!("choice-{i}"),"type":"decision",
            "title":"Ship it?","status":"completed","created_at":at+1000,"updated_at":at+1000,
            "decision":{"decision_id":format!("d-{i}"),"question":"Ship it?","revision":1,
                        "status":"accepted","resolved_choice":"accepted"}}),
    ]
}

fn seed() -> Result<(), String> {
    control("/__control/activity", &json!({"working":0,"jobs":0}))?;
    let mut cards = Vec::new();
    for i in 0..CHATS {
        let chat = session(i);
        control("/__control/rich", &json!({"session":chat,"count":ROWS,"stamp_step":1}))?;
        cards.extend(card(&chat, i));
    }
    control("/__control/artifacts", &json!({"artifacts":cards}))
}

pub(super) fn report(label: &str, values: &mut [f64]) {
    values.sort_by(f64::total_cmp);
    let percentile = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    println!(
        "perf {label} n={} p50={:.2}ms p95={:.2}ms",
        values.len(),
        percentile(50),
        percentile(95)
    );
}

fn opens() -> Stage {
    let mut samples: [Vec<f64>; 5] = Default::default();
    let mut spent = Duration::ZERO;
    let mut next = 0;
    let done = Rc::new(Cell::new(None));
    let mut opening = false;
    (
        "chat opens",
        Box::new(move |app, window, _| {
            // Each pair goes A B A B, so both return visits have a warm cache.
            let chat = session((next / 4) * 2 + next % 2);
            let warm = next % 4 >= 2;
            if opening {
                let Some((first, full)) = done.take() else { return false };
                headless::after_draw(None);
                let rows = app.active_messages().expect("mounted transcript");
                let cards = rows.iter().map(|r| r.artifacts.row_count()).sum::<usize>();
                check(
                    cards == 2 && rows.row_data(0).is_some_and(|r| r.id == format!("{chat}-0").as_str()),
                    &format!(
                        "{chat} warm={warm} {} mounted rows with {cards} cards",
                        rows.row_count()
                    ),
                );
                if !warm {
                    samples[0].push(first);
                }
                samples[if warm { 2 } else { 1 }].push(full);
                samples[if warm { 4 } else { 3 }].push(perf::ms(process_cpu() - spent));
                opening = false;
                next += 1;
                if next == 2 * CHATS {
                    for (label, values) in ["cold tail", "cold full", "warm full", "cold CPU", "warm CPU"].into_iter().zip(&mut samples) {
                        report(label, values);
                    }
                    return true;
                }
                return false;
            }
            if next == 0 {
                desktop::set_shown(window, true);
                desktop::headless_focus(true);
            }
            let held = app.engine.borrow().conversation(&chat).map_or(0, |c| c.len());
            check(
                held == if warm { ROWS } else { 0 },
                &format!("{chat} starts with {held} rows"),
            );
            let target = chat.clone();
            let last = format!("{chat}-{}", ROWS - 1);
            let result = done.clone();
            let first = Cell::new(None);
            spent = process_cpu();
            let at = Instant::now();
            headless::after_draw(Some(Box::new(move || {
                if result.get().is_some() {
                    return;
                }
                let Some(app) = crate::app() else { return };
                if app.active_session() != target {
                    return;
                }
                let Some(rows) = app.active_messages() else { return };
                if rows
                    .row_count()
                    .checked_sub(1)
                    .and_then(|i| rows.row_data(i))
                    .is_none_or(|r| r.id != last.as_str())
                {
                    return;
                }
                let elapsed = perf::ms(at.elapsed());
                let count = app.engine.borrow().conversation(&target).map_or(0, |c| c.len());
                if count == ROWS {
                    result.set(Some((first.get().unwrap_or(elapsed), elapsed)));
                } else if first.get().is_none() {
                    first.set(Some(elapsed));
                    app.engine.borrow_mut().load_older_page(&Session::new(&target), ROWS - count);
                }
            })));
            window.invoke_chat_chosen(chat.as_str().into());
            opening = true;
            false
        }),
    )
}

pub(super) fn run() {
    let mut seeded = false;
    let mut ready = None;
    let stages: Vec<Stage> = vec![
        (
            "synthetic fleet",
            Box::new(move |app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                if !seeded {
                    quiet(true);
                    headless::pace(headless::Pacing { partial: true, hz: 0 });
                    let result = seed();
                    check(result.is_ok(), &format!("seeded {CHATS} chats: {result:?}"));
                    seeded = true;
                    desktop::headless_focus(true);
                    return false;
                }
                if !(0..CHATS).all(|i| app.engine.borrow().artifact_count_for_session(&session(i)) == 2) {
                    return false;
                }
                ready.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(6)
            }),
        ),
        idle("focused", true, true, 5),
        idle("unfocused", false, true, 5),
        idle("hidden", false, false, 5),
        opens(),
        idle("hidden during measurement", false, false, 2),
        (
            "resume",
            Box::new(|app, window, _| {
                desktop::set_shown(window, true);
                let (known, missing) = app.measured_height("").1;
                let resumed = known > 0 && missing == 0;
                if resumed {
                    let peak = status(std::path::Path::new("/proc/self/status"), "VmHWM:");
                    println!("perf peak RSS {:.1} MB", peak as f64 / 1024.0);
                }
                resumed
            }),
        ),
    ];
    run_with_timeout(stages, Duration::from_secs(60));
}
