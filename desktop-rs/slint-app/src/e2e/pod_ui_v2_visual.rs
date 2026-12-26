//! Real Skia headless visual & geometry E2E check for Dynamic Pulse list rows
//! and all 17 `pod_ui_v2` native blocks across dark/light themes and sizes,
//! and a dashboard's own entries in its "…" menu.
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use slint::{ComponentHandle, Model};
use std::time::Duration;

use super::{Stage, check, open_row_menu, pick_row_action, posts, run_stages, shot};
use crate::{AppWindow, DashboardsBridge, PrefEditor};

const ACTION: &str = "/dashboards/dynamic-pulse/action";

fn menu(w: &AppWindow) -> Vec<String> {
    w.global::<DashboardsBridge>().get_menu().iter().map(|row| row.label.to_string()).collect()
}

/// Presses a control by its accessible id, also when it is scrolled away.
fn press_control(w: &AppWindow, id: &'static str) -> bool {
    let found = ElementQuery::from_root(w)
        .match_predicate(move |e| e.accessible_id().is_some_and(|v| v == id))
        .find_first();
    found.inspect(ElementHandle::invoke_accessible_default_action).is_some()
}

/// How often the Host was told to reset the queue.
fn resets() -> usize {
    posts(ACTION).iter().filter(|sent| sent["body"]["action"] == "reset").count()
}

fn chevrons(w: &AppWindow) -> Vec<ElementHandle> {
    ElementQuery::from_root(w)
        .match_predicate(|e| {
            e.accessible_id()
                .is_some_and(|id| id == "native-control:open")
                && e.size().width > 0.0
                && e.size().height > 0.0
        })
        .find_all()
}

fn verify_dynamic_pulse_geometry(w: &AppWindow) {
    let buttons = chevrons(w);
    let min_visible = if w.window().size().height <= 640 { 3 } else { 5 };
    check(
        buttons.len() >= min_visible,
        &format!(
            "expected >= {min_visible} visible list chevron buttons, found {}",
            buttons.len()
        ),
    );
    if buttons.is_empty() {
        return;
    }
    let mut right_edges = Vec::new();
    let mut ys = Vec::new();
    for (idx, btn) in buttons.iter().enumerate() {
        let pos = btn.absolute_position();
        let size = btn.size();
        // Compact fixed square (~30px): NEVER stretched into a wide rectangle!
        check(
            size.width >= 24.0 && size.width <= 36.0 && (size.width - size.height).abs() <= 2.5,
            &format!(
                "chevron[{idx}] compact square: {:.1}x{:.1} at ({:.1}, {:.1})",
                size.width, size.height, pos.x, pos.y
            ),
        );
        right_edges.push(pos.x + size.width);
        ys.push((pos.y, pos.y + size.height));
    }
    let min_right = right_edges.iter().copied().fold(f32::INFINITY, f32::min);
    let max_right = right_edges.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    check(
        (max_right - min_right) <= 1.5,
        &format!(
            "all list chevrons align at trailing edge without zigzagging (spread {:.2}px: {:?})",
            max_right - min_right,
            right_edges
        ),
    );
    ys.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in ys.windows(2) {
        let gap = pair[1].0 - pair[0].1;
        check(
            gap >= 16.0,
            &format!(
                "adjacent list rows have clear vertical breathing room (chevron gap {:.1}px)",
                gap
            ),
        );
    }
    // Row 3 is a long multi-line row; its center-to-center distance to row 4 must exceed row 0->1.
    if ys.len() >= 5 {
        let short_step = ys[1].0 - ys[0].0;
        let long_step = ys[4].0 - ys[3].0;
        check(
            long_step > short_step + 12.0,
            &format!(
                "wrapped multi-line row expands vertically (short step {:.1}px vs long step {:.1}px)",
                short_step, long_step
            ),
        );
    }
}

pub fn run(out: String) {
    let stages: Vec<Stage> = vec![
        (
            "apply theme and open dashboards",
            Box::new(|app, w, _| {
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME")
                    && !theme.is_empty()
                {
                    app.engine.borrow_mut().set_reading_theme(&theme);
                    crate::pump();
                }
                if !app.engine.borrow().connected() {
                    return false;
                }
                crate::dashboards_view::open(app, w);
                true
            }),
        ),
        (
            "select dynamic-pulse and verify geometry",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    let b = w.global::<DashboardsBridge>();
                    if b.get_selected_id() != "dynamic-pulse" {
                        b.invoke_select("dynamic-pulse".into());
                        return false;
                    }
                    if b.get_detail_loading()
                        || b.get_blocks().row_count() < 3
                        || elapsed < Duration::from_millis(350)
                    {
                        return false;
                    }
                    verify_dynamic_pulse_geometry(w);
                    shot(&out, "dynamic-pulse");
                    true
                }
            }),
        ),
        open_row_menu("open the dashboard's menu"),
        (
            "the menu lists the dashboard's entries, then deleting it",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    let shown = menu(w);
                    check(
                        shown == ["History", "Wake author", "Clear history", "Delete dashboard"],
                        &format!("dashboard menu {shown:?}"),
                    );
                    shot(&out, "dynamic-pulse-menu");
                    true
                }
            }),
        ),
        pick_row_action("choose the entry that destroys something", 2),
        (
            "it asks before it runs",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    let ask = w.global::<PrefEditor>();
                    check(ask.get_confirm_title() == "Clear history?", "the question names the entry");
                    check(posts(ACTION).is_empty(), "nothing runs before the answer");
                    shot(&out, "dynamic-pulse-menu-confirm");
                    ask.invoke_confirmed();
                    true
                }
            }),
        ),
        (
            "it runs once after a yes",
            Box::new(|_, w, _| {
                if w.global::<DashboardsBridge>().get_toast() != "History cleared" {
                    return false;
                }
                let sent = posts(ACTION);
                check(sent.len() == 1 && sent[0]["body"]["action"] == "clear", "the entry ran once");
                true
            }),
        ),
        open_row_menu("open the menu again"),
        pick_row_action("choose History", 0),
        (
            "the menu follows the page that opened",
            Box::new(|_, w, _| {
                let b = w.global::<DashboardsBridge>();
                if b.get_drill_depth() != 1 || b.get_drill_loading() {
                    return false;
                }
                let shown = menu(w);
                check(shown == ["Wake author", "Delete dashboard"], &format!("history menu {shown:?}"));
                b.invoke_drill_back();
                true
            }),
        ),
        (
            "press the page's own button that destroys something",
            Box::new(|_, w, _| {
                if w.global::<DashboardsBridge>().get_drill_depth() != 0 {
                    return false;
                }
                press_control(w, "native-control:Reset queue")
            }),
        ),
        (
            "the button asks before it runs, and a no runs nothing",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    check(w.get_overlay() == crate::look::CONFIRM, "the button opens the question");
                    check(w.global::<PrefEditor>().get_confirm_title() == "Reset queue?", "the question names the button");
                    check(resets() == 0, "nothing runs before the answer");
                    shot(&out, "dynamic-pulse-button-confirm");
                    super::headless::press(slint::platform::Key::Escape);
                    true
                }
            }),
        ),
        (
            "press the button again",
            Box::new(|_, w, elapsed| {
                if !w.get_overlay().is_empty() || elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(resets() == 0, "Escape runs nothing");
                press_control(w, "native-control:Reset queue")
            }),
        ),
        (
            "say yes",
            Box::new(|_, w, elapsed| {
                if w.get_overlay() != crate::look::CONFIRM || elapsed < Duration::from_millis(300) {
                    return false;
                }
                w.global::<PrefEditor>().invoke_confirmed();
                true
            }),
        ),
        (
            "the button runs once after a yes",
            Box::new(|_, w, _| {
                if w.global::<DashboardsBridge>().get_toast() != "Queue reset" {
                    return false;
                }
                check(resets() == 1, &format!("the button ran {} times", resets()));
                true
            }),
        ),
        (
            "select pod-ui-v2 showcase and capture top",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    let b = w.global::<DashboardsBridge>();
                    if b.get_selected_id() != "pod-ui-v2" {
                        b.invoke_select("pod-ui-v2".into());
                        return false;
                    }
                    if b.get_detail_loading()
                        || b.get_blocks().row_count() < 10
                        || elapsed < Duration::from_millis(350)
                    {
                        return false;
                    }
                    shot(&out, "pod-ui-v2-top");
                    true
                }
            }),
        ),
        (
            "scroll pod-ui-v2 showcase and capture mid",
            Box::new({
                let out = out.clone();
                move |_, w, elapsed| {
                    if elapsed < Duration::from_millis(80) {
                        return false;
                    }
                    let size = w.window().size();
                    let x = size.width as f32 * 0.65;
                    let y = size.height as f32 * 0.55;
                    super::headless::wheel(x, y, -560.0);
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    shot(&out, "pod-ui-v2-mid");
                    true
                }
            }),
        ),
        (
            "scroll pod-ui-v2 showcase and capture bottom",
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(80) {
                    return false;
                }
                let size = w.window().size();
                let x = size.width as f32 * 0.65;
                let y = size.height as f32 * 0.55;
                super::headless::wheel(x, y, -720.0);
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                shot(&out, "pod-ui-v2-bottom");
                true
            }),
        ),
    ];
    run_stages(stages);
}
