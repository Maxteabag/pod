//! The last part of `--check long-chat-cost`: what opening a chat costs with
//! the long chat in the pane beside it. Each chat is opened as a click in the
//! explorer opens it; the lines say how long until the first frame that shows
//! it, what the UI thread spent on the click and until all was quiet, and how
//! many transcripts were built for it.

use std::time::Duration;

use serde_json::json;
use slint::platform::Key;

use super::{Stage, check, control, quiet};
use crate::headless;
use crate::perf;

const ROWS: usize = 200;
const CHATS: usize = 6;
/// An opened chat has asked its Host and drawn the answer by then.
const QUIET_AFTER: Duration = Duration::from_millis(900);

fn session(n: usize) -> String {
    // Past the working agents of the fake Host's roster.
    format!("agent-{}", 20 + n)
}

struct Opening {
    at: Duration,
    cpu: Duration,
    click: Duration,
    frames: usize,
    presented: usize,
}

/// Opens each of `chats` once, one after another.
fn open(kind: &'static str, chats: Vec<String>) -> Stage {
    let mut next = 0;
    let mut opening: Option<Opening> = None;
    let mut took: [Vec<f64>; 4] = Default::default();
    (kind, Box::new(move |app, window, _| {
        quiet(true);
        if let Some(started) = &opening {
            if perf::now() - started.at < QUIET_AFTER {
                return false;
            }
            let session = &chats[next];
            let loaded = app.engine.borrow().conversation(session).is_some_and(|c| !c.loading() && !c.is_empty());
            if app.active_session() != *session || !loaded {
                return false;
            }
            let spent = perf::thread_cpu().saturating_sub(started.cpu);
            let stats = perf::stats();
            let Some(first) = stats.frames.get(started.frames) else { return false };
            took[0].push(perf::ms(started.click));
            took[1].push(perf::ms(first.at.saturating_sub(started.at)));
            took[2].push(perf::ms(spent));
            took[3].push((perf::presented() - started.presented) as f64);
            opening = None;
            next += 1;
        }
        if next < chats.len() {
            let (frames, presented) = (perf::stats().frames.len(), perf::presented());
            let (at, cpu) = (perf::now(), perf::thread_cpu());
            window.invoke_chat_chosen(chats[next].as_str().into());
            opening = Some(Opening { at, cpu, click: perf::thread_cpu().saturating_sub(cpu), frames, presented });
            return false;
        }
        quiet(false);
        let [click, paint, cpu, presented] = took.each_mut().map(|values| {
            values.sort_by(f64::total_cmp);
            (values[values.len() / 2], values[values.len() - 1])
        });
        println!(
            "perf chat-open {kind}: click {:.1} ms (longest {:.1}); first frame after {:.1} ms (longest {:.1}); UI thread {:.1} ms until quiet; {} transcripts built (most {})",
            click.0, click.1, paint.0, paint.1, cpu.0, presented.0, presented.1,
        );
        check(true, &format!("{} chats opened: {kind}", chats.len()));
        true
    }))
}

/// The long chat stays in its pane; the chats open in the one beside it.
pub(super) fn stages(long_chat: &'static str) -> Vec<Stage> {
    let chats: Vec<String> = (0..CHATS).map(session).collect();
    let pair: Vec<String> = (0..CHATS * 2).map(|n| session(n % 2)).collect();
    let mut prepared = false;
    vec![
        ("a pane beside the long chat", Box::new(move |app, _, elapsed| {
            if !std::mem::replace(&mut prepared, true) {
                let now = chrono::Utc::now().timestamp_millis();
                let ended: Vec<_> = ["code", "table", "list", "prose"]
                    .map(|kind| json!({"op": "turn", "conv": "conv-1", "turn": {"turn_id": format!("t-{kind}"), "status": "completed",
                        "started_at_ms": now - 1000, "ended_at_ms": now, "worked_ms": 1000, "tool_count": 0}}))
                    .into();
                let mut sent = control("/__control/live-event", &json!({"session": long_chat, "event": {"server_now_ms": now, "ops": ended}}))
                    .and_then(|()| control("/__control/activity", &json!({"working": 0, "jobs": 0})));
                for n in 0..CHATS {
                    sent = sent.and_then(|()| control("/__control/rich", &json!({"session": session(n), "count": ROWS})));
                }
                check(sent.is_ok(), &format!("{CHATS} chats of {ROWS} rows, nothing working: {sent:?}"));
                headless::press_with(&[Key::Control, Key::Alt], "v");
                return false;
            }
            elapsed > Duration::from_secs(2) && app.engine.borrow().panes().pane_count() == 2
        })),
        open("for the first time", chats.clone()),
        open("again, after five others", chats),
        open("back and forth between two", pair),
    ]
}
