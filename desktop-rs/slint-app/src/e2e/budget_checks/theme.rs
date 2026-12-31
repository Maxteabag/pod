//! On Linux, from desktop-rs with the optimized e2e binary already built
//!
//! ```sh
//! CLARP_CHECK_PROFILE=release CLARP_BUDGET_THEME=studio-dark \
//!     slint-app/tests/check.sh frame-budget /var/tmp/studio-budget
//! ```
//!
//! `tools/theme-budget` runs the same three scenarios in fresh processes.
//! Only its children set CLARP_BUDGET_SCENARIO to select a single window.
//!
//! Each invocation gets the regular foreground desktop and a private fake Host.
//! Measure one loaded chat in three separate windows of time. The benchmark
//! never asks for redraws while observing. Idle includes the focused composer.
//! The active windows include the first input and finish on the first draw
//! after the last input. Keep recording the ensuing glide and other work.
//! Inspect the screenshots and theme-budget.json even on a budget failure.

mod metrics;
mod trace;

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::reading_theme;
use i_slint_core::{
    accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

use super::{SETTLE, busy_agents};
use crate::e2e::{Stage, check, control, exit_code, quiet, run_stages};
use crate::headless::{self, Pacing};
use crate::{App, AppWindow};

const ROWS: usize = 120;
const CONVERSATION: &str = "budget-rachel";
const HZ: u32 = 60;
const PARTIAL: Pacing = Pacing {
    partial: true,
    hz: HZ,
};
const IDLE: Duration = Duration::from_secs(8);
const TAIL: Duration = Duration::from_millis(1200);
const DRAFT: &str = "please check the late afternoon departure and add the platform number and walking time to the ferry.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Idle,
    Scroll,
    Typing,
}

impl Case {
    const ALL: [Self; 3] = [Self::Idle, Self::Scroll, Self::Typing];

    fn requested() -> Result<Vec<Self>, String> {
        let Some(request) = std::env::var_os("CLARP_BUDGET_SCENARIO") else {
            return Ok(Self::ALL.to_vec());
        };
        Self::ALL
            .into_iter()
            .find(|case| Some(case.name()) == request.to_str())
            .map(|case| vec![case])
            .ok_or_else(|| "expected CLARP_BUDGET_SCENARIO to be idle, scroll or typing".into())
    }

    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Scroll => "scroll",
            Self::Typing => "typing",
        }
    }

    fn inputs(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::Scroll => HZ as usize * 5,
            Self::Typing => DRAFT.len(),
        }
    }

    fn rate(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Scroll => HZ,
            Self::Typing => 20,
        }
    }

    fn due(self, index: usize) -> Duration {
        Duration::from_secs_f64(index as f64 / f64::from(self.rate()))
    }
}

/// The rendered input target in logical pixels. Slint element debug names
/// are stripped from release builds, but the accessibility IDs survive.
#[derive(Clone, Copy)]
struct Target {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
}

impl Target {
    fn find(w: &AppWindow, id: &str) -> Result<Self, String> {
        fn visit(item: ItemRc, id: &str) -> Option<ItemRc> {
            if !item.is_visible() {
                return None;
            }
            if item
                .accessible_string_property(AccessibleStringProperty::Id)
                .is_some_and(|name| name == id)
            {
                return Some(item);
            }
            let mut child = item.first_child();
            while let Some(current) = child {
                child = current.next_sibling();
                if let Some(found) = visit(current, id) {
                    return Some(found);
                }
            }
            None
        }

        let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
        let item = visit(root, id).ok_or_else(|| format!("missing {id}"))?;
        let rect = item.geometry();
        let at = item.map_to_window(rect.origin);
        let (width, height) = (rect.size.width, rect.size.height);
        let size = w.window().size();
        let scale = w.window().scale_factor();
        if width <= 0.
            || height <= 0.
            || at.x < -1.
            || at.y < -1.
            || (at.x + width) * scale > size.width as f32 + 1.
            || (at.y + height) * scale > size.height as f32 + 1.
        {
            return Err(format!("empty or offscreen {id}"));
        }
        Ok(Self {
            x: at.x,
            y: at.y,
            width,
            height,
            scale,
        })
    }

    fn painted(self, rects: &[[u32; 4]]) -> bool {
        rects.iter().any(|&[x, y, width, height]| {
            width > 0
                && height > 0
                && (x as f32) < (self.x + self.width) * self.scale
                && (y as f32) < (self.y + self.height) * self.scale
                && (x + width) as f32 > self.x * self.scale
                && (y + height) as f32 > self.y * self.scale
        })
    }
}

fn foreground(w: &AppWindow) -> bool {
    let look = w.global::<crate::ChatLook>();
    crate::platform::desktop::window_focused()
        && look.get_window_shown()
        && w.window().is_visible()
        && !w.window().is_minimized()
        && !look.get_reduced_motion()
        && w.get_surface() == "chats"
        && w.get_sidebar_visible()
        && w.get_overlay().is_empty()
        && !w.get_switcher_open()
        && w.global::<crate::ChatMenu>().get_open().is_empty()
        && !w.global::<crate::FindBridge>().get_open()
        && !w.global::<crate::ArtifactPanelBridge>().get_open()
        && !w.global::<crate::LaunchHub>().get_instant_open()
        && !w.global::<crate::LinkHints>().get_active()
}

/// Check the selection and the applied palette and grammar. Unknown IDs
/// normally resolve to the default theme, which would invalidate the run.
fn workspace(app: &App, w: &AppWindow, id: &str) -> Result<(), String> {
    let engine = app.engine.borrow();
    let theme = reading_theme::effective(id);
    let design = w.global::<crate::Design>();
    let palette = w.global::<crate::Palette>();
    let grammar = reading_theme::grammar(id);
    if engine.reading_theme() != id
        || design.get_material().as_str() != grammar.material.token()
        || design.get_stream().as_str() != grammar.stream.token()
        || design.get_texture().as_str() != grammar.texture.token()
        || (design.get_surface_opacity() - grammar.surface_opacity as f32).abs() > 0.0001
        || [
            ("window", palette.get_window()),
            ("text", palette.get_text()),
            ("accent", palette.get_accent()),
        ]
        .iter()
        .any(|&(key, color)| theme[key].as_str().and_then(crate::view::color) != Some(color))
    {
        return Err(format!("the window does not have theme {id}"));
    }
    let Some(pane) = app.active_view() else {
        return Err("missing active pane".into());
    };
    if !foreground(w) || pane.mentions.row_count() != 0 {
        return Err(
            "expected a foreground chat with sidebar, normal motion and no open menus".into(),
        );
    }
    if engine.connection_state() != "live"
        || engine.panes().pane_count() != 1
        || !pane.shown
        || !pane.active
        || pane.session != "rachel"
        || pane.working
        || pane.messages.row_count() < ROWS
        || busy_agents(app) != 0
        || !engine.background_jobs().is_empty()
    {
        return Err("expected one populated chat on the idle fleet".into());
    }
    Ok(())
}

struct Run {
    out: String,
    id: String,
    document: RefCell<Value>,
}

impl Run {
    fn save(&self) {
        let path = format!("{}/theme-budget.json", self.out);
        let saved = fs::write(&path, self.document.borrow().to_string());
        check(saved.is_ok(), &format!("wrote {path} {:?}", saved.err()));
    }

    fn abort(&self, reason: String) {
        check(false, &reason);
        self.document.borrow_mut()["error"] = json!(reason);
    }

    fn aborted(&self) -> bool {
        !self.document.borrow()["error"].is_null()
    }
}

fn fixture(run: Rc<Run>) -> Stage {
    (
        "theme fixture",
        Box::new(move |app, _, elapsed| {
            if app.engine.borrow().connection_state() != "live" {
                if elapsed < Duration::from_secs(12) {
                    return false;
                }
                run.abort("the fake Host never connected".into());
                return true;
            }
            app.engine.borrow_mut().set_reading_theme(&run.id);
            crate::pump();
            // A fresh conversation ID displaces the two welcome messages
            // even when the first /log completed before this setup.
            let sent = control("/__control/activity", &json!({"working": 0, "jobs": 0}))
                .and_then(|()| {
                    control(
                        "/__control/rich",
                        &json!({"session": "rachel", "count": ROWS}),
                    )
                })
                .and_then(|()| {
                    control(
                        "/__control/agent",
                        &json!({"session": "rachel", "set": {"conversation_id": CONVERSATION}}),
                    )
                });
            if let Err(error) = sent {
                run.abort(format!("setting up the fake Host: {error}"));
                return true;
            }
            app.engine.borrow_mut().select(&Session::new("rachel"));
            app.engine.borrow_mut().reconnect();
            crate::pump();
            headless::pace(PARTIAL);
            true
        }),
    )
}

/// Let the off-screen row measurements finish before settling. A fixed
/// quiet period follows. Never choose the sample by observing a low cost.
fn settle(run: Rc<Run>) -> Stage {
    let mut prepared = None;
    let mut ready_since = None;
    let last = format!("rachel-{}", ROWS - 1);
    (
        "settle theme",
        Box::new(move |app, w, elapsed| {
            if run.aborted() {
                return true;
            }
            // The production tail request reads 100 rows. Load the older
            // page before placing the reader at the end and starting timers.
            let (older, loaded) = app
                .engine
                .borrow()
                .conversation("rachel")
                .filter(|c| !c.loading() && c.conversation_id() == CONVERSATION)
                .map(|c| {
                    (
                        c.has_more(),
                        c.len() == ROWS
                            && c.rows().first().is_some_and(|r| r.id == "rachel-0")
                            && c.rows().last().is_some_and(|r| r.id == last),
                    )
                })
                .unwrap_or_default();
            if older && !loaded && elapsed < Duration::from_secs(12) {
                app.engine.borrow_mut().load_older(&Session::new("rachel"));
                crate::pump();
                return false;
            }
            if loaded && prepared.is_none() {
                prepared = Some(headless::frames_drawn());
                headless::pointer_exit();
                app.to_latest();
                app.focus_composer();
                // Prime the retained buffer before the quiet period. Even a
                // completely still idle window must have displayed the scene.
                w.window().request_redraw();
                quiet(true);
                return false;
            }
            let (known, pending) = app.measured_height(&last).1;
            let report = app.active_report();
            let ready = loaded
                && known >= ROWS
                && pending == 0
                && report.composer_focused
                && report.at_end
                && app.active_draft().is_empty()
                && !w.global::<crate::Motion>().get_held()
                && prepared.is_some_and(|before| headless::frames_drawn() > before);
            if elapsed > Duration::from_secs(12) {
                run.abort(format!(
                    "chat did not settle: loaded={loaded}, heights={known}/{pending}, {report:?}"
                ));
                return true;
            }
            if !ready {
                ready_since = None;
                return false;
            }
            if elapsed - *ready_since.get_or_insert(elapsed) < SETTLE {
                return false;
            }
            if let Err(error) = workspace(app, w, &run.id) {
                run.abort(error);
            }
            true
        }),
    )
}

fn measure(run: Rc<Run>, case: Case) -> Stage {
    let mut recording = None;
    let name = case.name();
    (
        name,
        Box::new(move |app, w, _| {
            if run.aborted() {
                return true;
            }
            let Some(trace) = recording.as_ref() else {
                let target = if case == Case::Typing {
                    "composer-box"
                } else {
                    "chat"
                };
                let result = Target::find(w, &format!("{target}:{}", app.active_id()))
                    .and_then(|area| trace::begin(case, area, app));
                match result {
                    Ok(started) => recording = Some(started),
                    Err(error) => run.abort(error),
                }
                return false;
            };
            let moving = w.global::<crate::Motion>().get_held();
            if !trace::done(trace, moving) {
                return false;
            }
            let result = metrics::finish(trace, app, moving);
            recording = None;
            match result {
                Ok(value) => {
                    run.document.borrow_mut()["scenarios"][name] = value;
                    if let Err(error) = workspace(app, w, &run.id) {
                        run.abort(error);
                    }
                    crate::e2e::shot(&run.out, name);
                    let path = format!("{}/{name}.png", run.out);
                    match crate::e2e::visual_matrix::budget_backdrop(app, w, &run.id, &path) {
                        Ok(probe) => {
                            run.document.borrow_mut()["scenarios"][name]["backdrop"] = probe
                        }
                        Err(error) => {
                            run.document.borrow_mut()["scenarios"][name]["passed"] = json!(false);
                            run.abort(error);
                        }
                    }
                    run.save();
                }
                Err(error) => run.abort(error),
            }
            true
        }),
    )
}

pub(super) fn run(out: String, requested: OsString) {
    if let Err(error) = fs::create_dir_all(&out) {
        check(false, &format!("creating {out}: {error}"));
        return run_stages(Vec::new());
    }
    let id = requested.to_string_lossy().into_owned();
    let run = Rc::new(Run {
        document: RefCell::new(json!({
            "version": 1, "status": "running", "passed": false, "theme": id, "scenarios": {},
            "renderer": "headless-software", "partialRepaint": true, "hz": HZ,
            "pid": std::process::id(), "debugAssertions": cfg!(debug_assertions),
            "cpuUnit": "percent of one logical CPU", "fixture": "fake-host rich",
            "limits": {
                "minimumScrollFps": HZ, "idleCpuPercentExclusive": metrics::IDLE_PERCENT,
                "typingRenderP95MsExclusive": super::FRAME_BUDGET, "refreshMs": metrics::REFRESH_MS,
                "maximumIdleFps": crate::e2e::live_checks::NO_SHIMMER_FPS,
            },
        })),
        out,
        id,
    });
    if requested.to_str().is_none()
        || run.id.is_empty()
        || reading_theme::normalized_theme_id(&run.id) != run.id
    {
        run.abort("CLARP_BUDGET_THEME must name an available theme".into());
    }
    let cases = Case::requested().unwrap_or_else(|error| {
        run.abort(error);
        Vec::new()
    });
    if run.aborted() {
        run.document.borrow_mut()["status"] = json!("failed");
        run.save();
        return run_stages(Vec::new());
    }
    run.document.borrow_mut()["definition"] = json!(reading_theme::effective(&run.id).as_ref());
    run.document.borrow_mut()["requestedScenarios"] =
        json!(cases.iter().map(|case| case.name()).collect::<Vec<_>>());
    // Invalidate a previous result before a connection or stage can time out.
    run.save();
    let mut stages = vec![fixture(run.clone())];
    for &case in &cases {
        stages.push(settle(run.clone()));
        stages.push(measure(run.clone(), case));
    }
    stages.push((
        "theme verdict",
        Box::new(move |app, w, _| {
            quiet(false);
            let mut doc = run.document.borrow_mut();
            let size = w.window().size();
            let scale = w.window().scale_factor();
            doc["physical"] = json!([size.width, size.height]);
            let logical = size.to_logical(scale);
            doc["logical"] = json!([logical.width, logical.height]);
            doc["scale"] = json!(scale);
            doc["roster"] = json!(app.engine.borrow().roster().agents().len());
            doc["rows"] = json!(app.active_messages().map(|rows| rows.row_count()));
            let palette = w.global::<crate::Palette>();
            let design = w.global::<crate::Design>();
            doc["live"] = json!({
                "theme": app.engine.borrow().reading_theme(),
                "session": app.active_session().as_str(), "panes": app.engine.borrow().panes().pane_count(),
                "material": design.get_material().to_string(), "stream": design.get_stream().to_string(),
                "texture": design.get_texture().to_string(), "surfaceOpacity": design.get_surface_opacity(),
                "bodyFamily": palette.get_body_family().to_string(),
                "codeFamily": palette.get_code_family().to_string(),
                "chromeFamily": palette.get_chrome_family().to_string(),
            });
            let complete = cases
                .iter()
                .all(|case| doc["scenarios"][case.name()]["passed"].is_boolean());
            check(complete, "all requested scenarios recorded a verdict");
            let passed = exit_code() == 0
                && cases
                    .iter()
                    .all(|case| doc["scenarios"][case.name()]["passed"] == true);
            doc["status"] = json!(if passed { "passed" } else { "failed" });
            doc["passed"] = json!(passed);
            drop(doc);
            run.save();
            true
        }),
    ));
    run_stages(stages);
}
