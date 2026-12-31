//! Exercise the production path from the loaded artifact library to the
//! first software-rendered frame. Keep projection, scroll gaps and paint
//! times separate. All media, HTML and Markdown here are local fixtures.

use clarp_core::chat_key::Session;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};
use slint::platform::Key;
use slint::{ComponentHandle, Model};

use super::{Stage, check, control, run_stages, shot};
use crate::{ArtifactPanelBridge, artifact_panel, headless, perf, updates_view};

const CASES: &[&str] = &[
    "document", "research", "diff", "html", "form", "plan", "table", "outline",
];

fn fixtures() -> Vec<Value> {
    let mut entries = Vec::new();
    let sections = (1..=120)
        .map(|n| format!("## Section {n}\n\n**Measured** text for an ordinary report. Chapter {n} contains a [local reference](https://example.invalid).\n\n"))
        .collect::<String>();
    let notes = (1..=180).map(|n| format!("<section><h2>Finding {n}</h2><p>Turn the dial {n}. A short explanation.</p></section>")).collect::<String>();
    for &id in CASES {
        let mut row = match id {
            "document" => json!({"type":"document","content":sections}),
            "research" => json!({"type":"research","content":sections}),
            "outline" => {
                json!({"type":"document","content":format!("# Summary\n\n```mermaid\ngraph LR\nA-->B\nB-->C\n```\n\n{sections}")})
            }
            "diff" => json!({"type":"code_change","repository":"workspace","files_changed":2,
                "diff":(0..240).map(|i| format!("-old({i});\n+new({i});\n")).collect::<String>()}),
            "html" => {
                json!({"type":"html_form","content":format!("<html><body><h1>Page</h1>{notes}</body></html>"),"read_only":true,"version":"one"})
            }
            "form" => {
                json!({"type":"html_form","content":format!("<html><body><form><input name='answer'>{notes}</form></body></html>"),
                "answer_schema":{"type":"object","properties":{"answer":{"type":"string"}}},"version":"one"})
            }
            "plan" => {
                json!({"type":"plan","plan":{"title":"Plan","items":(0..130).map(|i| json!({"title":format!("Review {i}"),
                "status":if i==5 {"in_progress"} else {"completed"}})).collect::<Vec<_>>(),"total_count":130,"completed_count":129}})
            }
            "table" => json!({"type":"data","columns":["Item","Count","Value"],
                "rows":(0..240).map(|i|json!([format!("Item {i}"),i,i*7])).collect::<Vec<_>>()}),
            _ => unreachable!(),
        };
        row["artifact_id"] = json!(id);
        row["title"] = json!(format!("Reader {id}"));
        row["session"] = json!("rachel");
        row["agent_id"] = json!("rachel");
        row["agent_name"] = json!("Rachel");
        row["created_at"] = json!(1_728_000_000_000_i64);
        row["updated_at"] = row["created_at"].clone();
        row["summary"] = json!("Local artifact benchmark");
        row["status"] = json!("ready");
        entries.push(row);
    }
    entries
}

#[derive(Default)]
struct Sample {
    at: Duration,
    prepared: f64,
    cpu: f64,
    first: usize,
    visible: Option<usize>,
    scroll: Vec<(f64, f32)>,
}

fn painted(window: &crate::AppWindow) -> bool {
    i_slint_backend_testing::ElementQuery::from_root(window)
        .match_predicate(|e| {
            e.accessible_id().as_deref() == Some("reader-viewport") && e.size().height > 0.
        })
        .find_first()
        .is_some_and(|viewport| {
            headless::has_text_contrast(super::rect(&viewport), window.window().scale_factor())
        })
}

fn open(stages: &mut Vec<Stage>, id: &'static str, visit: usize, out: &str, hz: u32) {
    let sample = Rc::new(RefCell::new(Sample::default()));
    let begin = sample.clone();
    stages.push((
        "open resident document",
        Box::new(move |app, window, _| {
            let mut s = begin.borrow_mut();
            s.first = headless::frames_drawn() as usize;
            s.at = perf::now();
            let start = perf::thread_cpu();
            updates_view::open_report(app, window, id, "rachel");
            s.cpu = perf::ms(perf::thread_cpu().saturating_sub(start));
            s.prepared = perf::ms(perf::now().saturating_sub(s.at));
            let rendered = begin.clone();
            headless::after_draw(Some(Box::new(move || {
                if rendered.borrow().visible.is_some() {
                    return;
                }
                let Some(window) = crate::window() else {
                    return;
                };
                if painted(&window) {
                    rendered.borrow_mut().visible =
                        Some(headless::frames_drawn().saturating_sub(1) as usize);
                }
            })));
            headless::full_frame();
            true
        }),
    ));
    let dir = out.to_owned();
    let inspected = sample.clone();
    stages.push((
        "inspect mounted report",
        Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(450) {
                return false;
            }
            let s = inspected.borrow();
            if headless::frames_drawn() as usize <= s.first {
                return false;
            }
            headless::after_draw(None);
            let Some(first) = s.visible else {
                shot(&dir, &format!("reader-blank-{id}"));
                check(false, &format!("{id} opened without visible body pixels"));
                return true;
            };
            let Some(drawn) = perf::stats().frames.get(first).cloned() else {
                return false;
            };
            let b = window.global::<ArtifactPanelBridge>();
            check(
                b.get_open() && b.get_mode() == "report" && updates_view::current_report() == id,
                "the requested reader is mounted",
            );
            let count = b.get_blocks().row_count();
            let bytes = b.get_copy_text().len();
            check(
                count > 0 && bytes > 0,
                &format!("{id} has a real body ({count} blocks, {bytes} bytes)"),
            );
            println!(
                "perf artifact {}",
                json!({
                    "case":id,"visit":visit,"prepare":s.prepared,"cpu":s.cpu,
                    "first":perf::ms(drawn.at.saturating_sub(s.at)),"draw":perf::ms(drawn.took),
                    "bytes":bytes,"blocks":count,"hz":hz,"blank":first.saturating_sub(s.first),
                })
            );
            if visit == 0 {
                shot(&dir, &format!("reader-{id}"));
            }
            true
        }),
    ));
    if visit == 1 {
        let moving = sample.clone();
        stages.push((
            "start moving reader",
            Box::new(move |_, window, _| {
                let shared = moving.clone();
                headless::pace(headless::Pacing { partial: true, hz });
                window.invoke_focus_artifact_panel();
                let start = perf::now();
                let first = headless::frames_drawn() as usize;
                let mut state = shared.borrow_mut();
                state.first = first;
                state.at = start;
                drop(state);
                headless::after_draw(Some(Box::new(move || {
                    let mut s = shared.borrow_mut();
                    if s.scroll.len() >= 60 {
                        return;
                    }
                    let Some(window) = crate::window() else {
                        return;
                    };
                    let now = perf::ms(perf::now().saturating_sub(start));
                    s.scroll.push((now, window.get_report_offset()));
                    if s.scroll.len() < 60 {
                        headless::press(if s.scroll.len() <= 42 {
                            Key::DownArrow
                        } else {
                            Key::UpArrow
                        });
                    }
                })));
                headless::press(Key::DownArrow);
                headless::full_frame();
                true
            }),
        ));
        let dir = out.to_owned();
        stages.push((
            "measure scroll frames",
            Box::new(move |_, window, elapsed| {
                if sample.borrow().scroll.len() < 60 && elapsed < Duration::from_secs(9) {
                    return false;
                }
                headless::after_draw(None);
                headless::pace(headless::Pacing::default());
                let s = sample.borrow();
                let movement = s
                    .scroll
                    .windows(2)
                    .filter(|v| (v[0].1 - v[1].1).abs() > 1.0)
                    .count();
                let frames = perf::stats()
                    .frames
                    .into_iter()
                    .skip(s.first)
                    .take(s.scroll.len())
                    .map(|f| perf::ms(f.took))
                    .collect::<Vec<_>>();
                check(
                    movement > 40 && s.scroll.len() == 60,
                    &format!("{id} reader scrolled in {movement} frames"),
                );
                check(
                    painted(window),
                    &format!("{id} still has visible body pixels after scrolling"),
                );
                println!(
                    "perf artifact_scroll {}",
                    json!({"case":id,"hz":hz,"times":s.scroll,"movement":movement,"draw_ms":frames})
                );
                shot(&dir, &format!("reader-{id}-scrolled"));
                true
            }),
        ));
    }
    stages.push((
        "leave reader",
        Box::new(|app, window, _| {
            artifact_panel::close(app, window);
            true
        }),
    ));
}

pub(super) fn run(out: String) {
    let hz = std::env::var("CLARP_BUDGET_HZ")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(60);
    let mut stages: Vec<Stage> = vec![
        (
            "install artifacts",
            Box::new(|app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                app.engine.borrow_mut().select(&Session::new("rachel"));
                crate::pump();
                let seeded = control(
                    "/__control/artifacts",
                    &json!({"artifacts":fixtures(),"session":"rachel"}),
                );
                check(seeded.is_ok(), "the synthetic library was accepted");
                app.engine.borrow_mut().load_artifacts_library();
                true
            }),
        ),
        (
            "await library",
            Box::new(|app, _, _| {
                let engine = app.engine.borrow();
                CASES.iter().all(|id| engine.artifact_by_id(id).is_some())
            }),
        ),
    ];
    for visit in 0..3 {
        for &id in CASES {
            open(&mut stages, id, visit, &out, hz);
        }
    }
    run_stages(stages);
}
