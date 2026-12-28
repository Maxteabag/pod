//! Exercise both module forms while Settings has borrowed the sidebar space.
use super::{AppWindow, ModulesBridge, Stage, bounds, check, click, item, requests, settled, shot};
use crate::headless;
use beauty_compiler::geometry::Box2;
use i_slint_core::{items::TextInput, window::WindowInner};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

const INTERVAL: &str = "module-editor-interval";
const IDLE: &str = "module-editor-idle";
const DEBOUNCE: &str = "module-editor-debounce";
const SAVE: &str = "module-editor-save";
const CANCEL: &str = "module-editor-cancel";
const IDLE_PATH: &str = "/modules/intentions/janitors/idle";

fn focused(w: &AppWindow, id: &str, value: &str) -> bool {
    let input = WindowInner::from_pub(w.window())
        .focus_item
        .borrow()
        .upgrade();
    input.is_some_and(|node| {
        crate::e2e::row_overlap_checks::id_of(&node).as_deref() == Some(id)
            && node
                .downcast::<TextInput>()
                .is_some_and(|i| i.as_pin_ref().text() == value)
            && bounds::control(w, id).is_some()
    })
}

fn replace(text: &str) {
    headless::press_with(&[Key::Control], "a");
    headless::type_text(text);
}

fn confirm_toggle(w: &AppWindow, on: bool) {
    let note = w.global::<crate::ArtifactPanelBridge>().get_save_toast();
    let expected = if on {
        "Sidebar shown"
    } else {
        "Sidebar hidden"
    };
    check(
        note == expected
            && w.get_sidebar_visible() == on
            && item(w, "sidebar-row:rachel").is_none(),
        &format!("Ctrl+B confirms {expected} over the editor, got {note:?}"),
    );
}

// A time is a number and the menu for its unit, on one line.
fn timed(w: &AppWindow, id: &str) -> Option<Box2> {
    let amount = bounds::control(w, id)?;
    let unit = bounds::control(w, &format!("{id}-unit"))?;
    (amount.right() + 3.9 <= unit.0)
        .then(|| Box2(amount.0, amount.1, unit.right() - amount.0, amount.3))
}

fn geometry(w: &AppWindow, model: bool) {
    let area = |id| bounds::control(w, id);
    let hook = area("module-editor-hook");
    let enabled = area("module-editor-enabled");
    let save = area(SAVE);
    let cancel = area(CANCEL);
    let close = |a: f32, b: f32| (a - b).abs() <= 1.;
    check(
        save.zip(cancel).zip(enabled).is_some_and(|((s, c), a)| {
            s.1 >= a.bottom() + 3.9 && s.right() + 3.9 <= c.0 && close(s.1, c.1)
        }),
        &format!(
            "enabled {enabled:?}, Save {save:?} and Cancel {cancel:?} fit the editor viewport"
        ),
    );
    if model {
        let delay = timed(w, DEBOUNCE);
        check(
            delay
                .zip(hook)
                .is_some_and(|(d, h)| close(d.0, h.0) && close(d.right(), h.right()))
                && item(w, INTERVAL).is_none()
                && item(w, IDLE).is_none(),
            &format!("Debounce {delay:?} has the full Hook width {hook:?} without idle columns"),
        );
        bounds::form(w);
        return;
    }
    let first = timed(w, INTERVAL);
    let second = timed(w, IDLE);
    check(
        first
            .zip(second)
            .zip(hook)
            .zip(enabled)
            .is_some_and(|(((a, b), h), e)| {
                close(a.0, h.0)
                    && close(b.right(), h.right())
                    && a.right() + 7.9 <= b.0
                    && close(a.1, b.1)
                    && close(a.bottom(), b.bottom())
                    && (3.9..=24.).contains(&(e.1 - b.bottom()))
            })
            && item(w, DEBOUNCE).is_none()
            && item(w, "module-editor-model").is_none(),
        &format!(
            "idle fields {first:?} and {second:?} share {hook:?}, directly above enabled {enabled:?}"
        ),
    );
}

// Keep the original enabled-only edit and reset in the full-size walk.
// The two numeric edits here belong only to the fixture's idle janitor.
pub(super) fn compact(out: String) -> Stage {
    let mut original = None;
    let mut step = 0;
    let mut since = Duration::ZERO;
    (
        "edit both janitors in compact Settings",
        Box::new(move |_, w, elapsed| {
            if !settled(elapsed - since) {
                return false;
            }
            let window = w.window();
            let state = || {
                (
                    window.size(),
                    w.get_sidebar_visible(),
                    item(w, "sidebar-row:rachel").map(|r| r.size().width),
                )
            };
            let bridge = w.global::<ModulesBridge>();
            if bridge.get_busy() {
                return false;
            }
            let (size, sidebar, row) = *original.get_or_insert_with(state);
            match step {
                0 => {
                    let requested = if w.get_explorer_compact() {
                        w.get_explorer_compact_width()
                    } else {
                        w.global::<crate::Look>().get_explorer_width()
                    };
                    let rail = if w.get_nav_rail_visible() { 56. } else { 0. };
                    let room = size.to_logical(window.scale_factor()).width - requested - rail;
                    check(
                        row.is_some() == (sidebar && room >= 420. && !w.get_zen_active()),
                        &format!(
                            "initial Settings sidebar matches the available space {room}, row {row:?}"
                        ),
                    );
                    window.set_size(slint::LogicalSize::new(580., 940.));
                }
                1 => {
                    bounds::compact_controls(w, 580., sidebar);
                    shot(&out, "modules-compact-580");
                    if !click(w, "module-edit:idle") {
                        return false;
                    }
                }
                2 => {
                    geometry(w, false);
                    shot(&out, "modules-idle-580");
                    if !click(w, INTERVAL) {
                        return false;
                    }
                    replace("4");
                    headless::press_with(&[Key::Control], "b");
                }
                3 => {
                    confirm_toggle(w, !sidebar);
                    headless::type_text("5");
                    check(
                        focused(w, INTERVAL, "45"),
                        "typing after Ctrl+B edits Interval",
                    );
                    headless::press_with(&[Key::Control], "b");
                }
                4 => {
                    confirm_toggle(w, sidebar);
                    check(
                        focused(w, INTERVAL, "45"),
                        "restoring the sidebar keeps Interval focused",
                    );
                    window.set_size(slint::LogicalSize::new(520., 940.));
                }
                5 => {
                    geometry(w, false);
                    check(
                        focused(w, INTERVAL, "45"),
                        "resizing keeps the edited Interval and focus",
                    );
                    // The unit's menu comes between the two numbers.
                    headless::press(Key::Tab);
                    headless::press(Key::Tab);
                    // The field opens in minutes: the fixture waits half an hour.
                    replace("15");
                }
                6 => {
                    check(
                        focused(w, IDLE, "15"),
                        "Tab reaches Idle threshold and accepts input",
                    );
                    shot(&out, "modules-idle-520");
                    if !click(w, SAVE) {
                        return false;
                    }
                }
                7 => {
                    if !bridge.get_editor().id.is_empty() {
                        return false;
                    }
                    let patches = requests("PATCH", IDLE_PATH);
                    check(
                        patches.len() == 1
                            && patches[0]["body"]
                                == json!({"interval_seconds":45,"idle_threshold_seconds":900}),
                        "the idle edit writes exactly the two visible numeric changes",
                    );
                    if !click(w, "module-reset:idle") {
                        return false;
                    }
                }
                8 => {
                    if item(w, "module-reset-confirm:idle").is_some() {
                        click(w, "module-reset-confirm:idle");
                        return false;
                    }
                    if item(w, "module-customized:idle").is_some() {
                        return false;
                    }
                    check(
                        requests("POST", "/modules/intentions/janitors/idle/reset").len() == 1,
                        "idle values reset once",
                    );
                    bounds::compact_controls(w, 520., sidebar);
                    shot(&out, "modules-compact-520");
                    if !click(w, "module-edit:capture") {
                        return false;
                    }
                }
                9 => {
                    geometry(w, true);
                    shot(&out, "modules-capture-520");
                    if !click(w, DEBOUNCE) {
                        return false;
                    }
                    replace("17");
                }
                10 => {
                    check(
                        focused(w, DEBOUNCE, "17"),
                        "Debounce accepts keyboard edits",
                    );
                    if !click(w, CANCEL) {
                        return false;
                    }
                }
                11 => {
                    check(
                        bridge.get_editor().id.is_empty()
                            && requests("PATCH", "/modules/intentions/janitors/capture").is_empty(),
                        "Cancel discards the capture draft without a write",
                    );
                    window.set_size(size);
                }
                _ => {
                    check(
                        Some(state()) == original,
                        "returning to the wider settings page restores the sidebar and window size",
                    );
                    return true;
                }
            }
            step += 1;
            since = elapsed;
            false
        }),
    )
}

pub(super) fn keeper(out: String) -> Stage {
    const PATH: &str = "/modules/goals/janitors/goal_keeper";
    let mut original = None;
    let mut step = 0;
    let mut since = Duration::ZERO;
    (
        "edit and reset Goal keeper at 520 pixels",
        Box::new(move |_, w, elapsed| {
            if !settled(elapsed - since) {
                return false;
            }
            let window = w.window();
            let bridge = w.global::<ModulesBridge>();
            if bridge.get_busy() {
                return false;
            }
            match step {
                0 => {
                    original = Some(window.size());
                    window.set_size(slint::LogicalSize::new(520., 940.));
                }
                1 if !click(w, "module-edit:goal_keeper") => return false,
                1 => {}
                2 => {
                    let interval = timed(w, INTERVAL);
                    let debounce = timed(w, DEBOUNCE);
                    check(
                        interval.zip(debounce).is_some_and(|(i, d)| {
                            (i.0 - d.0).abs() <= 1. && (i.right() - d.right()).abs() <= 1.
                                && i.1 >= d.bottom() + 3.9
                        }) && item(w, IDLE).is_none(),
                        "Goal keeper has full-width Interval and Debounce controls",
                    );
                    if !click(w, INTERVAL) {
                        return false;
                    }
                    replace("42");
                    shot(&out, "modules-goal-keeper-520");
                }
                3 if !click(w, SAVE) => return false,
                3 => {}
                4 => {
                    if !bridge.get_editor().id.is_empty() {
                        return false;
                    }
                    let patches = requests("PATCH", PATH);
                    check(
                        patches.len() == 1 && patches[0]["body"] == json!({"interval_seconds": 42}),
                        "Goal keeper saves just the edited interval",
                    );
                    if !click(w, "module-reset:goal_keeper") {
                        return false;
                    }
                }
                5 => {
                    if item(w, "module-reset-confirm:goal_keeper").is_some() {
                        click(w, "module-reset-confirm:goal_keeper");
                        return false;
                    }
                    if item(w, "module-customized:goal_keeper").is_some() {
                        return false;
                    }
                    check(
                        requests("POST", &format!("{PATH}/reset")).len() == 1
                            && item(w, "module-customized:goal_keeper").is_none(),
                        "Goal keeper resets its settings through the module endpoint",
                    );
                    if let Some(size) = original {
                        window.set_size(size);
                    }
                    return true;
                }
                _ => unreachable!(),
            }
            since = elapsed;
            step += 1;
            false
        }),
    )
}

/// A janitor that says which settings it has: those are shown, and no others.
pub(super) fn live_agent(out: String) -> Stage {
    const PATH: &str = "/modules/recordings/janitors/live_agent";
    const EFFORT: &str = "module-editor-effort";
    let mut step = 0;
    let mut since = Duration::ZERO;
    (
        "choose the effort of Stream of Thought",
        Box::new(move |_, w, elapsed| {
            let bridge = w.global::<ModulesBridge>();
            if !settled(elapsed - since) || bridge.get_busy() {
                return false;
            }
            match step {
                0 if !click(w, "module-edit:live_agent") => return false,
                0 => {}
                1 => {
                    let editor = bridge.get_editor();
                    let defaults: Vec<_> = editor.default_tiers.iter().collect();
                    check(
                        defaults == ["Deep janitors", "Fast janitors"]
                            && editor.draft.default_tier == 0
                            && item(w, "module-editor-default-tier").is_some(),
                        "Stream of Thought says which default it uses",
                    );
                    check(
                        item(w, DEBOUNCE).is_none() && item(w, INTERVAL).is_none(),
                        "and shows no delay, which it does not have",
                    );
                    bounds::form(w);
                    if !click(w, EFFORT) {
                        return false;
                    }
                    replace("high");
                }
                2 => {
                    check(focused(w, EFFORT, "high"), "Effort accepts keyboard edits");
                    shot(&out, "modules-stream-of-thought");
                    if !click(w, SAVE) {
                        return false;
                    }
                }
                _ => {
                    if !bridge.get_editor().id.is_empty() {
                        return false;
                    }
                    let patches = requests("PATCH", PATH);
                    check(
                        patches.len() == 1 && patches[0]["body"] == json!({"effort": "high"}),
                        "saving writes just the effort",
                    );
                    return true;
                }
            }
            step += 1;
            since = elapsed;
            false
        }),
    )
}
