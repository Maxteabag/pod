//! Rendered-frame observer for server-rs/tools/feedback-lab. The sample clock
//! starts at Enter, before any send callback, and stops after software paint.
use clarp_core::chat_key::Session;
use super::{Stage, check, headless, rows, run_with_timeout};
use i_slint_backend_testing::ElementQuery;
use slint::{ComponentHandle, Model, platform::Key};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn visible(window: &crate::AppWindow, id: &str) -> bool {
    let key = format!("row:{id}");
    let size = window
        .window()
        .size()
        .to_logical(window.window().scale_factor());
    ElementQuery::from_root(window)
        .match_predicate(move |element| {
            if element.accessible_id().is_none_or(|a| a != key.as_str()) {
                return false;
            }
            let (x, y, w, h) = super::rect(element);
            w > 0. && h > 0. && x < size.width && y < size.height && x + w > 0. && y + h > 0.
        })
        .find_first()
        .is_some()
}

/// A change observed on a painted row. Keep this separate from SSE status:
/// a fast intermediate step may have come and gone within a single frame.
#[derive(serde::Serialize)]
struct Indicator {
    elapsed_ns: u128,
    key: String,
    title: String,
    timer: String,
}

fn observe(changes: &mut Vec<Indicator>, elapsed_ns: u128, live: &crate::LiveRow) {
    if changes.last().is_some_and(|last| {
        last.key == live.key.as_str()
            && last.title == live.title.as_str()
            && last.timer == live.meta.as_str()
    }) {
        return;
    }
    changes.push(Indicator {
        elapsed_ns,
        key: live.key.to_string(),
        title: live.title.to_string(),
        timer: live.meta.to_string(),
    });
}

pub(super) fn run() {
    let url = std::env::var("CLARP_BASE_URL").unwrap();
    assert!(
        url.strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.parse::<u16>().ok())
            .is_some()
    );
    let mut stages: Vec<Stage> = Vec::new();
    let show_when_ready = std::env::var("CLARP_FEEDBACK_SHOW_WHEN_READY").as_deref() == Ok("1");
    headless::pace(headless::Pacing {
        partial: true,
        hz: 0,
    });
    for session in std::env::var("CLARP_FEEDBACK_SESSIONS").unwrap().split(',') {
        assert!(session.starts_with("feedback-"));
        let selected = session.to_owned();
        let chat = selected.clone();
        let name = chat.clone();
        let done = Rc::new(Cell::new(false));
        let painted = done.clone();
        stages.push((
            "select",
            Box::new(move |app, _, _| {
                let mut engine = app.engine.borrow_mut();
                if engine.connection_state() != "live" || engine.roster().find(&selected).is_none()
                {
                    return false;
                }
                engine.set_show_when_ready(show_when_ready);
                engine.select(&Session::new(&selected));
                engine.set_chat_view(
                    &selected,
                    if selected.contains("-box-") {
                        "conversation"
                    } else {
                        "session"
                    },
                );
                drop(engine);
                crate::pump();
                true
            }),
        ));
        stages.push((
            "compose",
            Box::new(move |app, _, elapsed| {
                if app.active_session() != chat
                    || elapsed < Duration::from_millis(200)
                    || app
                        .engine
                        .borrow()
                        .conversation(&chat)
                        .is_none_or(|c| c.loading())
                {
                    return false;
                }
                let engine = app.engine.borrow();
                let tagged = engine
                    .conversation(&chat)
                    .is_some_and(|c| clarp_core::chat_view::tagged(c.rows()));
                let conversation = tagged && engine.chat_view_conversation(&chat);
                if !tagged
                    || conversation != chat.contains("-box-")
                    || engine.show_when_ready() != show_when_ready
                    || engine.roster().find(&chat).is_none_or(|a| a.busy)
                {
                    return false;
                }
                drop(engine);
                app.focus_composer();
                headless::type_text("Feedback sample");
                true
            }),
        ));
        stages.push((
            "enter",
            Box::new(move |app, _, _| {
                if app.active_draft() != "Feedback sample" {
                    return false;
                }
                let name = name.clone();
                let painted = painted.clone();
                let ack = Cell::new(None);
                let input = Rc::new(Cell::new((0_u128, Duration::MAX)));
                let returned = input.clone();
                let costs = Cell::new(None);
                let frame = Cell::new(None);
                let gaps = Cell::new(0_u64);
                let running_gaps = Cell::new(0_u64);
                let first_gap = Cell::new(None);
                let duplicates = Cell::new(0_u64);
                let indicators = RefCell::new(Vec::new());
                let before = headless::frames_drawn();
                let capture = std::env::var("CLARP_FEEDBACK_CAPTURE").ok();
                let during_pause = Cell::new(None);
                let cpu_start = crate::perf::thread_cpu();
                let ack_cpu = Cell::new(None);
                let started = Instant::now();
                let enter = ns();
                headless::after_draw(Some(Box::new(move || {
                    if painted.get() {
                        return;
                    }
                    let elapsed = started.elapsed().as_nanos();
                    let at = ns();
                    let cpu = crate::perf::thread_cpu().saturating_sub(cpu_start);
                    let Some(window) = crate::window() else {
                        return;
                    };
                    let drawn = rows(&window);
                    let folds = drawn.iter().filter(|r| {
                        r.live.status == "running" && r.live.key.starts_with("live:fold:")
                    });
                    let mut shown = folds.filter(|r| visible(&window, &r.id));
                    let first = shown.next();
                    if let Some(row) = first {
                        observe(&mut indicators.borrow_mut(), elapsed, &row.live);
                    }
                    let count = usize::from(first.is_some()) + shown.count();
                    if count > 1 {
                        duplicates.set(duplicates.get() + 1);
                    }
                    if count > 0 && ack.get().is_none() {
                        ack.set(Some(elapsed));
                        ack_cpu.set(Some(cpu.as_nanos()));
                        costs.set(Some(crate::perf::feedback_cost(returned.get().1)));
                        frame.set(Some(headless::frames_drawn() - before));
                        if let Some(dir) = &capture {
                            headless::save_frame(&format!("{dir}/{name}.png")).unwrap();
                        }
                    }
                    if let Some(dir) = &capture
                        && elapsed >= Duration::from_secs(5).as_nanos()
                        && during_pause.get().is_none()
                    {
                        during_pause.set(Some(elapsed));
                        headless::save_frame(&format!("{dir}/{name}-pause.png")).unwrap();
                    }
                    for row in drawn {
                        if (row.live.text.contains("Labanswer")
                            || row.blocks.iter().any(|b| b.text.contains("Labanswer")))
                            && visible(&window, &row.id)
                        {
                            painted.set(true);
                            println!(
                                "FEEDBACK {}",
                                serde_json::json!({"session": name, "enter_ns": enter,
                                    "ack_ns": ack.get(), "ack_frame": frame.get(), "answer_ns": at,
                                    "ack_cpu_ns": ack_cpu.get(),
                                    "key_ns": returned.get().0, "paint_ns": costs.get().map(|c| c.1),
                                    "wakes_ns": costs.get().map(|c| c.0),
                                    "duplicate_frames": duplicates.get(), "gap_frames": gaps.get(),
                                    "first_gap_ns": first_gap.get(), "running_gaps": running_gaps.get(),
                                    "indicators": indicators.borrow().as_slice(),
                                    "pause_ns": during_pause.get(),
                                    "show_when_ready": show_when_ready,
                                    "first_word_only": !row.live.text.contains("ready")
                                        && !row.blocks.iter().any(|b| b.text.contains("ready")),
                                    "streaming": !row.live.text.is_empty()})
                            );
                            return;
                        }
                    }
                    if ack.get().is_some() && count == 0 {
                        if super::view().busy {
                            if first_gap.get().is_none() {
                                first_gap.set(Some(at));
                            }
                            gaps.set(gaps.get() + 1);
                        }
                        // An end can precede its roster refresh. Count loss
                        // during a real running turn separately.
                        if crate::app().is_some_and(|app| {
                            let engine = app.engine.borrow();
                            engine.live_view(&name).and_then(|v| v.turn())
                                .is_some_and(|turn| turn.get("status").and_then(|s| s.as_str()) == Some("running"))
                        }) {
                            running_gaps.set(running_gaps.get() + 1);
                        }
                    }
                })));
                headless::press(Key::Return);
                input.set((started.elapsed().as_nanos(), crate::perf::now()));
                true
            }),
        ));
        stages.push((
            "answer",
            Box::new(move |_, _, _| {
                if !done.get() {
                    return false;
                }
                headless::after_draw(None);
                check(true, "answer drawn");
                true
            }),
        ));
    }
    // A cold ACP turn can have no tool or text for nearly forty seconds.
    run_with_timeout(stages, Duration::from_secs(75));
}

/// A fresh desktop for every probe. For a warm selection, the runner
/// removes the disk snapshot before pointer-up. Only a successful local
/// prefetch can supply the cached rows.
pub(super) fn switch() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let url = std::env::var("CLARP_BASE_URL").unwrap();
    assert!(
        url.strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.parse::<u16>().ok())
            .is_some()
    );
    let mode = std::env::var("CLARP_SWITCH_MODE").unwrap();
    let (hover, press) = (mode == "hover", mode == "press");
    let marker = std::path::PathBuf::from(std::env::var_os("CLARP_SWITCH_READY").unwrap());
    let ready = Rc::new(Cell::new(false));
    let painted = ready.clone();
    let mut stages: Vec<Stage> = Vec::new();
    headless::pace(headless::Pacing {
        partial: true,
        hz: 0,
    });
    stages.push((
        "intent",
        Box::new(move |app, window, elapsed| {
            if app.active_session() != "rachel"
                || elapsed < Duration::from_millis(400)
                || app
                    .engine
                    .borrow()
                    .conversation("rachel")
                    .is_none_or(|c| c.loading())
            {
                return false;
            }
            let Some((x, y, w, h)) = super::explorer_row("Mike") else {
                return false;
            };
            let intent = ns();
            if hover || press {
                headless::pointer_move(x + w * 0.6, y + h * 0.5);
            }
            if press {
                window.window().dispatch_event(WindowEvent::PointerPressed {
                    position: slint::LogicalPosition::new(x + w * 0.6, y + h * 0.5),
                    button: PointerEventButton::Left,
                });
            }
            println!("INTENT {intent}");
            true
        }),
    ));
    stages.push((
        "prefetch",
        Box::new(move |app, _, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                app.active_session() == "rachel"
                    && app.engine.borrow().conversation("mike").is_none(),
                "no selection before the click",
            );
            println!("READY {}", ns());
            true
        }),
    ));
    stages.push((
        "release",
        Box::new(move |app, window, _| {
            if !marker.exists() {
                return false;
            }
            let Some((x, y, w, h)) = super::explorer_row("Mike") else {
                return false;
            };
            let painted = painted.clone();
            let input = Rc::new(Cell::new((0_u128, Duration::MAX)));
            let returned = input.clone();
            let before = headless::frames_drawn();
            let started = Instant::now();
            let click = ns();
            headless::after_draw(Some(Box::new(move || {
                if painted.get() {
                    return;
                }
                let elapsed = started.elapsed().as_nanos();
                let Some(window) = crate::window() else {
                    return;
                };
                if rows(&window)
                    .iter()
                    .rev()
                    .any(|row| row.id.starts_with("cache-sample-") && visible(&window, &row.id))
                {
                    let (wakes, paint) = crate::perf::feedback_cost(returned.get().1);
                    println!(
                        "SWITCH {}",
                        serde_json::json!({"click": click,"ns":elapsed,
                            "input": returned.get().0, "wakes": wakes, "paint": paint,
                            "frame": headless::frames_drawn()-before})
                    );
                    painted.set(true);
                }
            })));
            if press {
                window
                    .window()
                    .dispatch_event(WindowEvent::PointerReleased {
                        position: slint::LogicalPosition::new(x + w * 0.6, y + h * 0.5),
                        button: PointerEventButton::Left,
                    });
            } else {
                headless::click(x + w * 0.6, y + h * 0.5);
            }
            input.set((started.elapsed().as_nanos(), crate::perf::now()));
            check(app.active_session() == "mike", "selected the intended row");
            check(
                app.engine
                    .borrow()
                    .conversation("mike")
                    .is_some_and(|c| c.rows().len() == 800),
                "loaded the entire snapshot",
            );
            true
        }),
    ));
    stages.push((
        "paint",
        Box::new(move |_, _, _| {
            if !ready.get() {
                return false;
            }
            headless::after_draw(None);
            true
        }),
    ));
    run_with_timeout(stages, Duration::from_secs(15));
}
