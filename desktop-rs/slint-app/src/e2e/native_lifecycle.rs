//! A real, already-open viewer. The isolated lab process outside the app
//! patches data after the screenshot, and creates a second instance before sharing.
use super::{Stage, check, headless, labelled, run_stages, shot};
use crate::{AppWindow, ArtifactPanelBridge, DashBlockView, NativeBridge};
use slint::{ComponentHandle, Model, platform::Key};
use std::{cell::Cell, rc::Rc, time::Duration};

fn block(window: &AppWindow, kind: &str) -> Option<DashBlockView> {
    for band in window.global::<NativeBridge>().get_bands().iter() {
        for lane in band.lanes.iter() {
            if let Some(block) = lane.blocks.iter().find(|v| v.kind == kind) {
                return Some(block);
            }
        }
    }
    None
}

fn table_y() -> Option<f32> {
    labelled("Data table").map(|(_, y, _, _)| y)
}

pub(super) fn run(out: String) {
    let id = std::env::var("POD_UI_LAB_ARTIFACT").expect("disposable lab artifact");
    let generator = std::env::var("POD_UI_LAB_GENERATOR").expect("disposable lab generator");
    let session = std::env::var("POD_UI_LAB_SESSION").expect("disposable lab session");
    assert!(std::env::var("CLARP_BASE_URL").is_ok_and(|v| v.starts_with("http://127.0.0.1:")));
    let top = Rc::new(Cell::new(0f32));
    let initial = top.clone();
    let saved = Rc::new(Cell::new(0f32));
    let position = saved.clone();
    let (first, opened, updated, finished) = (out.clone(), out.clone(), out.clone(), out.clone());
    let mut stages: Vec<Stage> = Vec::new();
    stages.push((
        "load lab",
        Box::new(move |app, _, _| {
            if app.engine.borrow().connection_state() != "live"
                || app.engine.borrow().roster().find(&session).is_none()
            {
                return false;
            }
            app.engine.borrow_mut().select(&session);
            app.engine.borrow_mut().load_updates();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "open lab artifact",
        Box::new(move |app, window, _| {
            if app.engine.borrow().artifact_by_id(&id).is_none() {
                return false;
            }
            crate::artifact_panel::open_artifact(app, window, &id);
            true
        }),
    ));
    stages.push((
        "dashboard template",
        Box::new(move |_, window, elapsed| {
            let bridge = window.global::<NativeBridge>();
            let Some(tabs) = block(window, "tabs") else {
                return false;
            };
            if bridge.get_loading() || elapsed < Duration::from_millis(400) {
                return false;
            }
            check(
                window.global::<ArtifactPanelBridge>().get_mode() == "native_ui",
                "native artifact inspector opened",
            );
            check(
                bridge.get_title() == "Pod Labs Command" && bridge.get_revision().ends_with('1'),
                "initial bound header and revision",
            );
            check(tabs.choices.row_count() == 2, "two tabs rendered");
            let panel = window.global::<ArtifactPanelBridge>();
            check(
                !panel.get_browser() && !panel.get_webview_active(),
                "closed catalog renders without a browser",
            );
            panel.set_fullscreen(true);
            panel.invoke_fullscreen_changed(true);
            true
        }),
    ));
    stages.push((
        "wide canvas and keyboard",
        Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(500) {
                return false;
            }
            let bridge = window.global::<NativeBridge>();
            check(
                bridge
                    .get_bands()
                    .iter()
                    .any(|band| band.lanes.row_count() == 2),
                "two independent Slint columns at desktop width",
            );
            shot(&first, "overview");
            headless::press_with(&[Key::Alt], "2");
            true
        }),
    ));
    stages.push((
        "filter workers",
        Box::new(move |_, window, _| {
            let Some(table) = block(window, "table") else {
                return false;
            };
            check(
                table.table_rows.row_count() == 24,
                "Alt+2 opened all 24 workers",
            );
            let bridge = window.global::<NativeBridge>();
            bridge.invoke_filter(true, table.key.clone(), "Oslo".into());
            bridge.invoke_sort(true, table.key.clone(), 0);
            bridge.invoke_select_row(true, table.key, 0);
            true
        }),
    ));
    stages.push((
        "scroll open canvas",
        Box::new(move |_, window, elapsed| {
            let Some(y) = table_y() else {
                return false;
            };
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            let table = block(window, "table").expect("telemetry");
            check(
                table.selected_row == 0
                    && table.table_rows.row_data(0).is_some_and(|r| {
                        r.cells.row_data(0).is_some_and(|s| s == "Oslo 01")
                            && r.cells.row_data(1).is_some_and(|s| s == "Busy")
                            && r.cells.row_data(2).is_some_and(|s| s == "19 ms")
                    }),
                "Oslo 01 was selected before the update",
            );
            initial.set(y);
            let bridge = window.global::<NativeBridge>();
            bridge.set_scroll_delta(0.35);
            bridge.set_scroll_request(bridge.get_scroll_request() + 1);
            true
        }),
    ));
    stages.push((
        "ready for external patch",
        Box::new(move |_, window, elapsed| {
            let Some(y) = table_y() else {
                return false;
            };
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                y < top.get() - 10.,
                &format!("scrolled native table from {} to {y}", top.get()),
            );
            position.set(y);
            shot(&opened, "opened");
            std::fs::write(format!("{opened}/opened"), "ready").expect("stage marker");
            true
        }),
    ));
    stages.push((
        "revision from SSE",
        Box::new(move |_, window, elapsed| {
            let bridge = window.global::<NativeBridge>();
            if !bridge.get_revision().ends_with('2')
                || bridge.get_loading()
                || elapsed < Duration::from_millis(400)
            {
                return false;
            }
            check(
                bridge.get_subtitle() == "Two runs are waiting for a worker.",
                "open canvas received new data",
            );
            let table = block(window, "table").expect("workers still active");
            let tab = block(window, "tabs").expect("tabs visible");
            check(
                tab.choices
                    .row_data(1)
                    .is_some_and(|item| item.key == tab.active),
                "workers tab survived refresh",
            );
            check(
                table.filter == "Oslo"
                    && table.table_rows.row_count() == 16
                    && table.sort_column == 0,
                "filter and sort survived refresh",
            );
            check(
                table.selected_row == 0
                    && table.table_rows.row_data(0).is_some_and(|r| {
                        r.cells.row_data(0).is_some_and(|s| s == "Oslo 01")
                            && r.cells.row_data(1).is_some_and(|s| s == "Ready")
                            && r.cells.row_data(2).is_some_and(|s| s == "11 ms")
                    }),
                "updated worker stays selected and shows its new state and latency",
            );
            check(
                table_y().is_some_and(|y| (y - saved.get()).abs() < 1.1),
                "scroll position survived refresh",
            );
            shot(&updated, "updated");
            let action = block(window, "actions")
                .expect("actions")
                .actions
                .row_data(1)
                .expect("check action");
            bridge.invoke_run_action(action.action_index);
            true
        }),
    ));
    stages.push((
        "action result",
        Box::new(move |_, window, _| {
            let b = window.global::<NativeBridge>();
            if b.get_busy() || b.get_message() != "Worker check complete" {
                return false;
            }
            check(b.get_error().is_empty(), "local action completed");
            b.set_type_id("labs-command".into());
            b.set_type_name("Pod Labs Command".into());
            b.invoke_save();
            true
        }),
    ));
    stages.push((
        "promoted then instantiated",
        Box::new(move |_, window, _| {
            let b = window.global::<NativeBridge>();
            if b.get_saved() != "labs-command"
                || b.get_shareable() != "labs-command"
                || b.get_busy()
            {
                return false;
            }
            if !std::path::Path::new(&out).join("instantiated").is_file() {
                return false;
            }
            check(
                b.get_error().is_empty() && b.get_saved() == b.get_shareable(),
                "saved type and a new instance precede Org publication",
            );
            b.invoke_share();
            true
        }),
    ));
    stages.push((
        "Org readback",
        Box::new(move |_, window, elapsed| {
            let b = window.global::<NativeBridge>();
            if b.get_busy()
                || b.get_message() != "Shared with Org"
                || elapsed < Duration::from_millis(400)
            {
                return false;
            }
            check(
                b.get_error().is_empty(),
                "verified Org sharing without closing canvas",
            );
            shot(&finished, "shared");
            true
        }),
    ));
    stages.push((
        "open scheduled generator",
        Box::new(move |app, window, _| {
            if app.engine.borrow().artifact_by_id(&generator).is_none() {
                return false;
            }
            crate::artifact_panel::open_artifact(app, window, &generator);
            true
        }),
    ));
    stages.push((
        "generator initial snapshot",
        Box::new(move |_, window, _| {
            let b = window.global::<NativeBridge>();
            if b.get_loading() || b.get_revision().is_empty() {
                return false;
            }
            check(
                b.get_bands().row_count() == 0
                    && b.get_revision().ends_with('1')
                    && b.get_error().is_empty(),
                "opening a generator reads its empty stored snapshot",
            );
            true
        }),
    ));
    stages.push((
        "automatic refresh while visible",
        Box::new(move |app, window, _| {
            let b = window.global::<NativeBridge>();
            if b.get_busy() || b.get_loading() || !b.get_revision().ends_with('2') {
                return false;
            }
            check(
                block(window, "list")
                    .and_then(|list| list.rows.row_data(0))
                    .is_some_and(|row| row.title == "Fresh reading")
                    && b.get_error().is_empty(),
                "viewer timer populated the empty list and displayed revision 2",
            );
            crate::artifact_panel::close(app, window);
            true
        }),
    ));
    stages.push((
        "no further refresh after closing",
        Box::new(move |_, window, elapsed| {
            // Keep the app alive for another full interval. The outside
            // driver counts invocations on the Host after this stage.
            if elapsed < Duration::from_millis(5500) {
                return false;
            }
            check(
                !window.global::<ArtifactPanelBridge>().get_open(),
                "canvas stayed closed for another refresh interval",
            );
            true
        }),
    ));
    run_stages(stages);
}
