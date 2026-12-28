//! CLARP_CHECK_PROFILE=release slint-app/tests/check.sh chat-energy
//! Time the first populated paint and the first paint with all rows. The
//! explorer opens a 100-row tail. Ask for the rest immediately after that
//! paint, without including the stage driver's 100 ms poll in either time.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::Model;

use super::{Stage, check, control, quiet, run_with_timeout};
use crate::{headless, perf, platform::desktop};

const ROWS: usize = 1000;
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

fn idle(name: &'static str, focused: bool, shown: bool, seconds: u64) -> Stage {
    let mut start: Option<(Instant, u64, u32, u32, Duration)> = None;
    (
        name,
        Box::new(move |_, window, _| {
            let Some((at, frames, recordings, measurements, cpu)) = start else {
                desktop::headless_focus(focused);
                desktop::set_shown(window, shown);
                check(desktop::window_focused() == focused, name);
                start = Some((
                    Instant::now(),
                    headless::frames_drawn(),
                    RECORDING.get(),
                    MEASURING.get(),
                    perf::thread_cpu(),
                ));
                return false;
            };
            if at.elapsed() < Duration::from_secs(seconds) {
                return false;
            }
            println!(
                "perf {name} {:.3}s recording={} measurement={} frames={} UI-CPU={:.2}ms",
                at.elapsed().as_secs_f64(),
                RECORDING.get() - recordings,
                MEASURING.get() - measurements,
                headless::frames_drawn() - frames,
                perf::ms(perf::thread_cpu().saturating_sub(cpu))
            );
            true
        }),
    )
}

fn session(i: usize) -> String {
    format!("agent-{}", 20 + i)
}

fn seed() -> Result<(), String> {
    control("/__control/activity", &json!({"working":0,"jobs":0}))?;
    let mut cards = Vec::new();
    for i in 0..CHATS {
        let chat = session(i);
        control("/__control/rich", &json!({"session":chat,"count":ROWS,"stamp_step":1}))?;
        let at = 1_789_459_200_000_i64 + 501_000;
        cards.push(
            json!({"session":chat,"artifact_id":format!("doc-{i}"),"type":"document",
            "title":"Report","content":"## Results\nAll steps passed.","created_at":at,"updated_at":at}),
        );
        cards.push(
            json!({"session":chat,"artifact_id":format!("choice-{i}"),"type":"decision",
            "title":"Ship it?","status":"completed","created_at":at+1000,"updated_at":at+1000,
            "decision":{"decision_id":format!("d-{i}"),"question":"Ship it?","revision":1,
                        "status":"accepted","resolved_choice":"accepted"}}),
        );
    }
    control("/__control/artifacts", &json!({"artifacts":cards}))
}

fn report(label: &str, values: &mut [f64]) {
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
    let mut samples: [Vec<f64>; 3] = Default::default();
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
                opening = false;
                next += 1;
                if next == 2 * CHATS {
                    for (label, values) in ["cold tail", "cold full", "warm full"].into_iter().zip(&mut samples) {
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
                    app.engine.borrow_mut().load_older_page(&target, ROWS - count);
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
                known > 0 && missing == 0
            }),
        ),
    ];
    run_with_timeout(stages, Duration::from_secs(60));
}
