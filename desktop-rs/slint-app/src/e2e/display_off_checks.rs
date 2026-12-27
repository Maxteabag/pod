//! `--check display-off`: a real window whose next frame the window system
//! does not hand out, as while the display is off. The UI thread must keep
//! answering, also when the window is resized meanwhile, and the window must
//! draw by itself once frames come again. A Vulkan layer
//! (tests/withhold_frames.c) withholds the frames while a file exists.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::ComponentHandle;

use super::{Stage, check, control, finish, quiet, run_with_timeout};
use crate::perf;

/// The first late frame may block for its whole timeout, a second.
const FIRST_LATE: Duration = Duration::from_millis(2500);
/// A resize ends one wait and starts the next: a second each.
const RESIZED: Duration = Duration::from_millis(3500);
const MEASURE: Duration = Duration::from_secs(5);
/// The stages run every 100 ms. A frame that blocks takes 1000 ms.
const ANSWERS_WITHIN: Duration = Duration::from_millis(500);

/// Lines of the layer's log that begin with `what`.
fn noted(flag: &str, what: &str) -> usize {
    std::fs::read_to_string(format!("{flag}.log")).map_or(0, |log| log.lines().filter(|line| line.starts_with(what)).count())
}

/// Measures how long the UI thread goes without running the stages, from
/// `settle` on, while a redraw is asked for on every run.
fn answers(flag: String, name: &'static str, settle: Duration) -> Stage {
    let mut last: Option<Instant> = None;
    let mut presented = 0;
    let (mut runs, mut longest, mut blocked) = (0, Duration::ZERO, Duration::ZERO);
    (name, Box::new(move |_, _, elapsed| {
        if elapsed < settle {
            return false;
        }
        let now = Instant::now();
        let Some(before) = last.replace(now) else {
            presented = noted(&flag, "presented");
            return false;
        };
        let gap = now - before;
        runs += 1;
        longest = longest.max(gap);
        if gap > ANSWERS_WITHIN {
            blocked += gap;
        }
        if elapsed < settle + MEASURE {
            return false;
        }
        println!("perf display-off {name}: {runs} runs in {:.1} s, longest wait {} ms, blocked {} ms", MEASURE.as_secs_f64(), longest.as_millis(), blocked.as_millis());
        check(longest < ANSWERS_WITHIN, &format!("{name}: the longest wait was {} ms", longest.as_millis()));
        check(noted(&flag, "presented") == presented, "no frame was presented meanwhile");
        true
    }))
}

/// An agent works, so its row shimmers, in a window that shows nothing: what
/// the app draws and spends by itself.
fn at_rest(flag: String) -> Stage {
    let mut from: Option<(Duration, usize)> = None;
    ("an agent works in the hidden window", Box::new(move |app, _, elapsed| {
        quiet(true);
        if !app.has_busy_chat.get() || elapsed < Duration::from_secs(2) {
            return false;
        }
        let Some((cpu, presented)) = from else {
            perf::probe_redraws(true);
            from = Some((perf::thread_cpu(), noted(&flag, "presented")));
            return false;
        };
        if elapsed < Duration::from_secs(2) + MEASURE {
            return false;
        }
        let redraws = perf::probe_redraws(false).len();
        let cpu = perf::ms(perf::thread_cpu().saturating_sub(cpu));
        println!("perf display-off hidden with a working agent: {redraws} redraws in {:.1} s, UI thread {cpu:.0} ms", MEASURE.as_secs_f64());
        check(redraws <= 5, &format!("a hidden window redraws nothing for an animation: {redraws} redraws"));
        check(noted(&flag, "presented") == presented, "and presents nothing");
        quiet(false);
        true
    }))
}

pub fn display_off_check(_out: String) {
    let Ok(flag) = std::env::var("CLARP_TEST_WITHHOLD") else {
        check(false, "display-off needs the layer that withholds frames");
        finish();
        return;
    };
    let resized = Rc::new(Cell::new(false));
    let mut released: Option<usize> = None;
    let stages: Vec<Stage> = vec![
        ("the window draws", Box::new({
            let flag = flag.clone();
            let mut asked = false;
            move |app, _, elapsed| {
                if !std::mem::replace(&mut asked, true) {
                    let set = control("/__control/agent", &json!({"session": "mike", "set": {"busy": true, "latest_state": "tool", "status_text": "Running the tests"}}));
                    check(set.is_ok(), &format!("an agent works: {set:?}"));
                }
                if elapsed < Duration::from_secs(2) || noted(&flag, "presented") < 3 || !app.has_busy_chat.get() {
                    return false;
                }
                check(std::fs::write(&flag, "").is_ok(), "the display goes off");
                true
            }
        })),
        answers(flag.clone(), "the UI answers with the display off", FIRST_LATE),
        at_rest(flag.clone()),
        ("the window is resized", Box::new({
            let resized = resized.clone();
            move |_, window, _| {
                window.window().set_size(slint::PhysicalSize::new(1100, 700));
                resized.set(true);
                true
            }
        })),
        answers(flag.clone(), "the UI answers after a resize", RESIZED),
        ("the window draws again by itself", Box::new({
            let flag = flag.clone();
            move |_, window, elapsed| {
                // Only the frame that was awaited may cause the draw.
                quiet(true);
                if elapsed < Duration::from_secs(1) {
                    return false;
                }
                let Some(before) = released else {
                    released = Some(noted(&flag, "presented"));
                    check(std::fs::remove_file(&flag).is_ok(), "the display comes on");
                    return false;
                };
                if noted(&flag, "presented") == before {
                    return false;
                }
                let size = window.window().size();
                check((size.width, size.height) == (1100, 700) && resized.get(), &format!("at its new size: {size:?}"));
                quiet(false);
                true
            }
        })),
        // The agent still works: its row moves again with no one asking.
        ("and goes on drawing", Box::new({
            let mut from = None;
            move |_, _, _| {
                quiet(true);
                noted(&flag, "presented") >= *from.get_or_insert_with(|| noted(&flag, "presented")) + 10
            }
        })),
    ];
    run_with_timeout(stages, Duration::from_secs(40));
}
