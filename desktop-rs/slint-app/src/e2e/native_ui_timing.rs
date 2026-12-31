//! --check native-ui-timings. A resident chat card, a real Slint canvas and
//! an isolated fake Host. The stage timer never supplies a latency timestamp.
use clarp_core::chat_key::Session;
use super::native_ui_checks::{block, click, element};
use super::{Rect, Stage, check, control, posts, quiet, rect, requests, rows, run_stages, shot, within};
use crate::{AppWindow, ArtifactPanelBridge, NativeBridge, artifact_panel, headless, perf};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const SESSION: &str = "native-timing";
const ITEM: &str = "/artifacts/native-health";
const ACTION: &str = "/artifacts/native-health/action";
const PROBE: &str = "native-control:Probe node";
const LANE: &str = "native-lane:1:0";
const STATION: &str = "native-cell:id:5:nodes:0:0";
const LOAD: &str = "native-cell:id:5:nodes:0:1";

fn bounds(id: &str) -> Option<Rect> {
    element(id).map(|e| rect(&e))
}

fn screen(w: &AppWindow) -> Rect {
    let size = w.window().size().to_logical(w.window().scale_factor());
    (0., 0., size.width, size.height)
}

fn viewport(w: &AppWindow) -> Option<Rect> {
    bounds("native-scroll-viewport")
        .filter(|r| r.2 >= 200. && r.3 >= 180. && within(r, &screen(w)))
}

fn no_external_open() -> bool {
    std::env::var_os("CLARP_TEST_OPEN_URL").is_some_and(|path| {
        !path.is_empty() && match std::fs::metadata(path) {
            Ok(file) => file.len() == 0,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Step { Open, Timeline, Table, Filter, Sort, Update, Action }

impl Step {
    fn target(self) -> Option<&'static str> {
        match self {
            Self::Open => Some("native-card:native-health"),
            Self::Timeline => Some("native-control:Timeline"),
            Self::Table => Some("native-control:Table"),
            Self::Sort => Some("native-heading:id:5:nodes:1"),
            Self::Action => Some(PROBE),
            Self::Filter | Self::Update => None,
        }
    }

    // Opening can paint the complete resident layout during the detail GET.
    // Wait for that read to settle separately before driving the next input.
    fn committed(self, w: &AppWindow) -> bool {
        let panel = w.global::<ArtifactPanelBridge>();
        let ui = w.global::<NativeBridge>();
        let updated = matches!(self, Self::Update | Self::Action);
        let revision = if updated { "Revision 2" } else { "Revision 1" };
        if !panel.get_open() || panel.get_mode() != "native_ui" || panel.get_aux_tab() != "canvas"
            || panel.get_browser() || panel.get_webview_active() || panel.get_can_open_external()
            || ui.get_title() != "Station monitor" || ui.get_revision() != revision
            || !ui.get_error().is_empty() || ui.get_busy()
        {
            return false;
        }
        let bands = ui.get_bands();
        let tab = match self { Self::Open => 0, Self::Timeline => 1, _ => 2 };
        if !block(bands.clone(), "tabs").is_some_and(|b| {
            b.choices.row_count() == 3 && b.choices.row_data(tab).is_some_and(|v| v.key == b.active)
        }) {
            return false;
        }
        if tab < 2 {
            let (kind, count, first) = if tab == 0 {
                ("list", 240, "Station 000")
            } else {
                ("timeline", 60, "Reading 000")
            };
            return bands.row_count() == 2 && block(bands, kind).is_some_and(|b| {
                b.rows.row_count() == count && b.rows.row_data(0).is_some_and(|r| r.title == first)
            });
        }
        let (filter, count, station, load, sort) = match self {
            Self::Table => ("", 240, "East 000", "240", -1),
            Self::Filter => ("west", 120, "West 001", "239", -1),
            Self::Sort => ("west", 120, "West 239", "1", 1),
            _ => ("west", 120, "West 239", "101", 1),
        };
        bands.row_count() == 3
            && block(bands.clone(), "actions").is_some_and(|b| {
                b.actions.row_count() == 1 && b.actions.row_data(0)
                    .is_some_and(|a| a.label == "Probe node" && a.action_index == 0)
            })
            && block(bands, "table").is_some_and(|b| {
                b.filter == filter && b.total == 240 && b.table_rows.row_count() == count
                    && b.sort_column == sort && !b.descending
                    && (!updated || b.selected_row == 0)
                    && b.table_rows.row_data(0).is_some_and(|r| {
                        r.cells.row_data(0).is_some_and(|s| s == station)
                            && r.cells.row_data(1).is_some_and(|s| s == load)
                    })
            })
            && (self != Self::Action || ui.get_message() == "Probe sent")
    }

    // Compare the affected content only. A blinking caret, tab highlight,
    // loading label or revision change elsewhere must not count as a result.
    fn ink(self, w: &AppWindow) -> Option<Vec<u8>> {
        let view = viewport(w)?;
        let area = match self {
            Self::Open | Self::Timeline => {
                let (x, y, width, height) = bounds(LANE)?;
                if height < 1000. || bounds(PROBE).is_some() {
                    return None;
                }
                (x + 16., y + 8., (width - 32.).min(180.), 80.)
            }
            // The receipt is above the viewport on the right, opposite the revision.
            Self::Action => (view.0 + view.2 - 160., view.1 - 36., 160., 36.),
            _ => {
                let (id, column) = if self == Self::Update { (LOAD, 1) } else { (STATION, 0) };
                let cell = element(id)?;
                let table = block(w.global::<NativeBridge>().get_bands(), "table")?;
                let value = table.table_rows.row_data(0)?.cells.row_data(column)?;
                if cell.accessible_label()? != value.as_str()
                    || !within(&rect(&cell), &bounds("native-table:id:5:nodes")?)
                {
                    return None;
                }
                rect(&cell)
            }
        };
        if self != Self::Action && !within(&area, &view) {
            return None;
        }
        Some(headless::frame_ink(area, w.window().scale_factor()))
    }
}

fn timed(name: &'static str, step: Step, out: &str) -> Stage {
    let out = out.to_owned();
    let logical = Rc::new(Cell::new(None::<Duration>));
    let frame = Rc::new(Cell::new(None::<usize>));
    let mut started: Option<(Duration, Duration, usize, usize)> = None;
    (name, Box::new(move |app, w, _| {
        if let Some((start, dispatch, first, gets)) = started {
            let Some(index) = frame.get() else { return false };
            if w.global::<NativeBridge>().get_loading() {
                return false;
            }
            headless::after_dispatch(None);
            headless::after_draw(None);
            quiet(false);
            let stats = perf::stats();
            let drawn = &stats.frames[index];
            let reads = requests("GET", ITEM).len().saturating_sub(gets);
            check(step.committed(w) && app.engine.borrow().native_canvas().is_some_and(|c| {
                c.id == "native-health" && c.session == SESSION && c.artifact.as_ref()
                    .is_some_and(|a| !a.has_command && a.has_action_command && a.refresh_interval_sec == 0)
            }), name);
            if step == Step::Update {
                check(reads > 0, "the open canvas received a fresh detail read");
            }
            let commit = logical.get().unwrap();
            println!("perf native_ui {}", json!({
                "case":name, "dispatch_ms":perf::ms(dispatch - start),
                "logical_ms":perf::ms(commit - start), "synchronous":commit == dispatch,
                "window_ms":perf::ms(drawn.at.saturating_sub(start)),
                "draw_ms":perf::ms(drawn.took), "prior_draws":index - first, "detail_gets":reads
            }));
            if matches!(step, Step::Open | Step::Timeline | Step::Update | Step::Action) {
                shot(&out, &format!("native-{name}"));
            }
            return true;
        }

        // Resolve geometry and inspect the prior frame outside the clock.
        let target = if let Some(id) = step.target() {
            let Some(control) = element(id) else { return false };
            if step == Step::Action && control.accessible_enabled() != Some(true) {
                return false;
            }
            let r = rect(&control);
            let visible = if step == Step::Open {
                app.active_session() == SESSION && within(&r, &screen(w))
            } else {
                viewport(w).is_some_and(|v| within(&r, &v))
            };
            if !visible {
                return false;
            }
            Some((r.0 + r.2 / 2., r.1 + r.3 / 2.))
        } else { None };
        let old = step.ink(w);
        if !matches!(step, Step::Open | Step::Table) && old.is_none() {
            return false;
        }
        if step == Step::Update && !block(w.global::<NativeBridge>().get_bands(), "table")
            .is_some_and(|b| b.selected_row == 0)
        {
            return false;
        }
        if step == Step::Action && (super::exit_code() != 0 || !posts(ACTION).is_empty()) {
            check(false, "refused to submit after a failure or prior action");
            return true;
        }
        let gets = requests("GET", ITEM).len();
        let first = headless::frames_drawn() as usize;
        quiet(true);
        let commit = logical.clone();
        headless::after_dispatch(Some(Box::new(move || {
            if commit.get().is_none() {
                let at = perf::now();
                if crate::window().is_some_and(|w| step.committed(&w)) {
                    commit.set(Some(at));
                }
            }
        })));
        let (commit, painted) = (logical.clone(), frame.clone());
        headless::after_draw(Some(Box::new(move || {
            if commit.get().is_none() || painted.get().is_some() {
                return;
            }
            if let Some(w) = crate::window()
                && step.committed(&w)
                && let Some(ink) = step.ink(&w)
                && ink.iter().filter(|v| **v > 48).take(12).count() == 12
                && old.as_ref() != Some(&ink)
            {
                painted.set(Some(headless::frames_drawn() as usize - 1));
            }
        })));
        let start = perf::now();
        match step {
            Step::Filter => headless::type_text("west"),
            Step::Update => {
                let result = control("/__control/native-ui", &json!({
                    "revision":2, "event":"artifact-updated", "timings":true
                }));
                if let Err(error) = result { check(false, &error); }
            }
            _ => {
                let (x, y) = target.unwrap();
                headless::click(x, y);
            }
        }
        let dispatch = perf::now();
        if step.committed(w) {
            logical.set(Some(dispatch));
        }
        started = Some((start, dispatch, first, gets));
        false
    }))
}

fn scroll(out: String) -> Stage {
    const FRAMES: usize = 60;
    let hz = std::env::var("CLARP_BUDGET_HZ").ok()
        .and_then(|s| s.parse::<u32>().ok()).filter(|hz| *hz > 0).unwrap_or(60);
    let offsets = Rc::new(RefCell::new(Vec::<f32>::with_capacity(FRAMES)));
    let changed = Rc::new(Cell::new(false));
    let mut start = None::<usize>;
    ("scroll stations", Box::new(move |_, w, _| {
        if let Some(first) = start {
            let offsets = offsets.borrow();
            if offsets.len() < FRAMES {
                return false;
            }
            headless::after_draw(None);
            headless::pace(headless::Pacing::default());
            quiet(false);
            let stats = perf::stats();
            let frames = &stats.frames[first..first + FRAMES];
            let gaps: Vec<_> = frames.windows(2).map(|p| perf::ms(p[1].at - p[0].at)).collect();
            let draws: Vec<_> = frames.iter().map(|f| perf::ms(f.took)).collect();
            let moves = offsets.windows(2).filter(|p| p[1] > p[0] + 1.).count();
            check(moves >= 48 && offsets[FRAMES - 1] > 1000. && changed.get()
                && w.global::<NativeBridge>().get_revision() == "Revision 2" && bounds(PROBE).is_none(),
                "the long list moved and painted new content");
            let size = w.window().size();
            println!("perf native_ui_scroll {}", json!({
                "hz":hz, "window_px":[size.width, size.height], "scale":w.window().scale_factor(),
                "clock_request":std::env::var("CLARP_BUDGET_CLOCK").unwrap_or_default(),
                "offset_px":&*offsets, "moves":moves, "interval_ms":gaps, "draw_ms":draws
            }));
            shot(&out, "native-scroll");
            return true;
        }
        let (Some(view), Some(lane)) = (viewport(w), element(LANE)) else { return false };
        if !w.get_artifact_panel_focused() || lane.size().height < view.3 * 10. {
            return false;
        }
        let area = (view.0 + 20., view.1 + view.3 / 2., 160., 100.);
        let scale = w.window().scale_factor();
        let before = headless::frame_ink(area, scale);
        start = Some(headless::frames_drawn() as usize);
        let origin = lane.absolute_position().y;
        let positions = offsets.clone();
        let painted = changed.clone();
        quiet(true);
        headless::pace(headless::Pacing { partial: true, hz });
        // Closed loop, one key per drawn frame. Cache the lane handle so
        // timing a scroll does not require walking 240 rows on every draw.
        headless::after_draw(Some(Box::new(move || {
            let mut positions = positions.borrow_mut();
            if positions.len() < FRAMES {
                positions.push(origin - lane.absolute_position().y);
                if positions.len() < FRAMES {
                    headless::press(Key::DownArrow);
                } else {
                    let after = headless::frame_ink(area, scale);
                    painted.set(after != before && after.iter().any(|v| *v > 48));
                }
            }
        })));
        headless::press(Key::DownArrow);
        false
    }))
}

pub(super) fn run(out: String) {
    let stages: Vec<Stage> = vec![
        ("seed fake canvas", Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            let seeded = std::env::var("CLARP_TOKEN").as_deref() == Ok("probe-token")
                && no_external_open()
                && !requests("GET", "/server-info").is_empty()
                && control("/__control/artifact-chat", &json!({
                    "session":SESSION, "types":["native-ui-timings"]
                })).is_ok();
            check(seeded, "seeded native timing data on the loopback fake Host");
            if !seeded {
                super::finish();
            }
            true
        })),
        ("select chat", Box::new(|app, _, _| {
            if app.engine.borrow().roster().find(SESSION).is_none() { return false; }
            app.engine.borrow_mut().select(&Session::new(SESSION));
            crate::pump();
            true
        })),
        ("resident native card", Box::new(|app, w, _| {
            app.active_session() == SESSION && rows(w).iter().any(|row| {
                row.artifacts.iter().any(|c| c.id == "native-health" && c.kind == "native_ui"
                    && c.action == "Open canvas" && !c.browser && c.preview.contains("Station 000"))
            })
        })),
        timed("open", Step::Open, &out),
        ("close", Box::new(|app, w, _| {
            artifact_panel::close(app, w);
            true
        })),
        ("unmounted", Box::new(|app, w, _| {
            !w.global::<ArtifactPanelBridge>().get_open() && app.engine.borrow().native_canvas().is_none()
                && w.global::<NativeBridge>().get_bands().row_count() == 0 && bounds(LANE).is_none()
        })),
        timed("warm_reopen", Step::Open, &out),
        ("wide canvas", Box::new(|_, w, _| {
            let panel = w.global::<ArtifactPanelBridge>();
            panel.set_fullscreen(true);
            panel.invoke_fullscreen_changed(true);
            true
        })),
        timed("timeline", Step::Timeline, &out),
        timed("table", Step::Table, &out),
        ("focus filter", Box::new(|_, _, _| click("native-filter:id:5:nodes"))),
        timed("filter", Step::Filter, &out),
        timed("sort", Step::Sort, &out),
        ("select sorted station", Box::new(|_, _, _| click(STATION))),
        timed("update", Step::Update, &out),
        timed("action", Step::Action, &out),
        ("back to stations", Box::new(|_, _, _| click("native-control:Stations"))),
        ("focus list", Box::new(|_, w, _| {
            if bounds(PROBE).is_some() || !block(w.global::<NativeBridge>().get_bands(), "list")
                .is_some_and(|b| b.rows.row_count() == 240) { return false; }
            w.invoke_focus_artifact_panel();
            true
        })),
        scroll(out),
        ("close canvas", Box::new(|app, w, _| {
            artifact_panel::close(app, w);
            true
        })),
        ("check wire", Box::new(|_, _, _| {
            let actions = posts(ACTION);
            let body = actions.first().map(|a| &a["body"]);
            check(actions.len() == 1 && body == Some(&json!({
                "action":"probe", "payload":{"node":2}, "expected_revision":2
            })), "exactly one typed fake action at the displayed revision");
            let other: usize = [
                "/send", "/artifacts/native-health/refresh", "/artifacts/native-health/promote-type",
                "/artifacts/native-health/discard", "/artifact-types/node-watch/share", "/dashboards/health/action",
            ].iter().map(|path| posts(path).len()).sum();
            check(other == 0, "no send, refresh, promotion, discard, share or dashboard action");
            check(no_external_open(), "the test opener received no external URL or file");
            println!("perf native_ui_wire {}", json!({
                "posts":actions.len(), "body":body, "other":other
            }));
            true
        })),
    ];
    run_stages(stages);
}
