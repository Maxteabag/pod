//! `--check native-ui` uses a fake Host and the production Slint window.
//! Click actual controls, type and navigate by key, then check the wire.
use clarp_core::chat_key::Session;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, platform::Key};
use std::time::Duration;

use super::{Stage, check, control, headless, posts, rows, run_stages, shot};
use crate::{
    AppWindow, ArtifactBridge, ArtifactPanelBridge, DashBand, DashBlockView, DashboardsBridge,
    NativeBridge,
};

const ACTION: &str = "/artifacts/native-health/action";
const REFRESH: &str = "/artifacts/native-health/refresh";
const PROMOTE: &str = "/artifacts/native-health/promote-type";
const SHARE: &str = "/artifact-types/node-watch/share";

pub(super) fn element(id: &str) -> Option<ElementHandle> {
    let id = id.to_string();
    ElementQuery::from_root(&crate::window()?)
        .match_predicate(move |e| {
            e.accessible_id().is_some_and(|v| v == id.as_str())
                && e.size().width > 0.0
                && e.size().height > 0.0
        })
        .find_first()
}

/// How many times a decision card on screen draws exactly this text.
pub(super) fn drawn_in(id: &str, text: &str) -> usize {
    let (Some(shown), text) = (element(&format!("decision-card:{id}")), text.to_owned()) else {
        return 0;
    };
    shown
        .query_descendants()
        .match_predicate(move |e| {
            e.accessible_role() == Some(AccessibleRole::Text)
                && e.size().height > 0.0
                && e.accessible_label()
                    .is_some_and(|label| label == text.as_str())
        })
        .find_all()
        .len()
}

pub(super) fn click(id: &str) -> bool {
    let Some(e) = element(id) else { return false };
    let (p, size) = (e.absolute_position(), e.size());
    headless::click(p.x + size.width / 2., p.y + size.height / 2.);
    true
}

/// Observe the pressed target before release can also trigger an ancestor.
pub(super) fn pressed_in(button: &i_slint_core::item_tree::ItemRc) -> bool {
    use i_slint_core::items::TouchArea;
    let mut pressed = false;
    super::row_overlap_checks::visit(button, &mut |item| {
        if let Some(area) = item.downcast::<TouchArea>()
            && item.is_visible()
            && area.as_pin_ref().enabled()
            && area.as_pin_ref().pressed()
        {
            pressed = true;
        }
        pressed
    });
    pressed
}

/// Check the rendered positions. The logical model has the same lanes
/// whether the viewport stacks them or displays them side by side.
pub(super) fn check_wide_columns(w: &AppWindow) {
    let bands = w.global::<NativeBridge>().get_bands();
    let Some(index) = bands.iter().position(|band| band.lanes.row_count() == 2) else {
        check(false, "missing two-column layout");
        return;
    };
    let lane = |i| element(&format!("native-lane:{index}:{i}"));
    let (Some(a), Some(b)) = (lane(0), lane(1)) else {
        check(false, "both native columns must be mounted");
        return;
    };
    let (left, right) = (a.absolute_position(), b.absolute_position());
    let (width, second) = (a.size().width, b.size().width);
    check(
        width >= 250.
            && second >= 250.
            && left.x + width < right.x
            && (left.y - right.y).abs() < 1.1,
        &format!(
            "two Slint columns at ({}, {}) and ({}, {}), widths {width} and {second}",
            left.x, left.y, right.x, right.y
        ),
    );
}

pub(super) fn check_table_heading(table: &DashBlockView) {
    let frame = element(&format!("native-table:{}", table.key));
    let header = element(&format!("native-heading:{}:0", table.key));
    let aligned = frame.zip(header).is_some_and(|(frame, header)| {
        let y = header.absolute_position().y - frame.absolute_position().y;
        (0.0..=3.0).contains(&y)
            && header.size().height >= 25.
            && header.size().width >= 80.
            && header.accessible_label().is_some_and(|label| {
                table
                    .table_headers
                    .row_data(0)
                    .is_some_and(|title| label == title.as_str())
            })
    });
    check(aligned, "table heading is visible above the first row");
}

pub(super) fn button(label: &'static str) -> Stage {
    (
        label,
        Box::new(move |_, _, elapsed| {
            elapsed >= Duration::from_millis(180) && click(&format!("native-control:{label}"))
        }),
    )
}

pub(super) fn block(bands: ModelRc<DashBand>, kind: &str) -> Option<DashBlockView> {
    for band in bands.iter() {
        for lane in band.lanes.iter() {
            if let Some(b) = lane.blocks.iter().find(|b| b.kind == kind) {
                return Some(b);
            }
        }
    }
    None
}

fn push(revision: u64, event: &'static str) -> Stage {
    (
        event,
        Box::new(move |_, _, _| {
            check(
                control(
                    "/__control/native-ui",
                    &json!({"revision":revision,"event":event}),
                )
                .is_ok(),
                event,
            );
            true
        }),
    )
}

fn preserved(revision: u64) -> Stage {
    (
        "live canvas",
        Box::new(move |_, window, _| {
            let ui = window.global::<NativeBridge>();
            if ui.get_loading() || ui.get_revision() != format!("Revision {revision}").as_str() {
                return false;
            }
            let Some(table) = block(ui.get_bands(), "table") else {
                return false;
            };
            check(
                table.filter == "west"
                    && table.table_rows.row_count() == 2
                    && table.sort_column == 1
                    && table.selected_row == 1
                    && table
                        .table_rows
                        .row_data(0)
                        .unwrap()
                        .cells
                        .row_data(1)
                        .unwrap()
                        == "2",
                &format!(
                    "Revision {revision} retains the active tab, disclosure, filter, numeric sort and selected row"
                ),
            );
            true
        }),
    )
}

pub(super) fn run(out: String) {
    let docked = out.clone();
    let light = out.clone();
    let custom = out.clone();
    let accent = std::rc::Rc::new(std::cell::Cell::new(slint::Color::default()));
    let before_theme = accent.clone();
    let (chat, canvas, table, share, dashboard) =
        (out.clone(), out.clone(), out.clone(), out.clone(), out);
    let stages: Vec<Stage> = vec![
        (
            "fixture",
            Box::new(|app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                check(
                    control(
                        "/__control/artifact-chat",
                        &json!({"session":"native-lab","types":["native_ui"]}),
                    )
                    .is_ok(),
                    "fake Host seeded the chat",
                );
                true
            }),
        ),
        (
            "chat",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().find("native-lab").is_none() {
                    return false;
                }
                app.engine.borrow_mut().select(&Session::new("native-lab"));
                crate::pump();
                true
            }),
        ),
        (
            "inline",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let Some(card) = rows(window)
                    .iter()
                    .find_map(|r| r.artifacts.iter().find(|a| a.kind == "native_ui"))
                else {
                    return false;
                };
                check(
                    card.action == "Open canvas"
                        && !card.browser
                        && card.native_metrics.row_count() == 3
                        && card.native_metrics.row_data(0).unwrap().value == "8101",
                    "bound desktop layout is previewed inline as native metrics",
                );
                shot(&chat, "native-chat");
                click(&format!("native-card:{}", card.id))
            }),
        ),
        (
            "panel",
            Box::new(move |_, w, elapsed| {
                let panel = w.global::<ArtifactPanelBridge>();
                let ui = w.global::<NativeBridge>();
                if elapsed < Duration::from_millis(500)
                    || ui.get_loading()
                    || ui.get_bands().row_count() == 0
                {
                    return false;
                }
                check(
                    panel.get_open()
                        && panel.get_mode() == "native_ui"
                        && !panel.get_browser()
                        && !panel.get_webview_active()
                        && !panel.get_can_open_external(),
                    "native panel owns the canvas without a web view",
                );
                check(
                    ui.get_title() == "Service health"
                        && block(ui.get_bands(), "chart").is_some_and(|b| !b.plot.is_empty()),
                    "bound chart and header rendered",
                );
                check(
                    ui.get_shareable().is_empty()
                        && element("native-control:Share with Org").is_none(),
                    "no share before saving a type",
                );
                check(
                    posts(ACTION).is_empty()
                        && posts(REFRESH).is_empty()
                        && posts(PROMOTE).is_empty()
                        && posts(SHARE).is_empty(),
                    "preview and open do not execute any commands",
                );
                shot(&docked, "native-docked");
                panel.set_fullscreen(true);
                panel.invoke_fullscreen_changed(true);
                true
            }),
        ),
        (
            "wide",
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                check_wide_columns(w);
                shot(&canvas, "native-canvas");
                true
            }),
        ),
        button("Nodes"),
        button("Node details"),
        (
            "filter focus",
            Box::new(|_, _, _| click("native-filter:id:5:nodes")),
        ),
        (
            "keyboard filter",
            Box::new(|_, w, _| {
                headless::type_text("west");
                let ui = w.global::<NativeBridge>();
                check(
                    block(ui.get_bands(), "table")
                        .is_some_and(|b| b.filter == "west" && b.table_rows.row_count() == 2),
                    "real keystrokes filter rows without invoking chat shortcuts",
                );
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "keyboard sort",
            Box::new(|_, _, _| {
                headless::press(Key::RightArrow);
                headless::press(Key::Return);
                true
            }),
        ),
        preserved(1),
        button("Ask lab"),
        (
            "inspect prompt",
            Box::new(|_, window, _| {
                let bridge = window.global::<NativeBridge>();
                check(
                    bridge.get_recipient().contains("native-lab")
                        && bridge.get_prompt() == "Inspect the current reading before responding.",
                    "show the destination and complete prompt before sending",
                );
                check(
                    posts("/send").is_empty(),
                    "a button label alone never sends a prompt",
                );
                true
            }),
        ),
        push(2, "artifact_updated"),
        preserved(2),
        (
            "stale prompt",
            Box::new(|_, window, _| {
                let bridge = window.global::<NativeBridge>();
                check(
                    bridge.get_prompt().is_empty(),
                    "a newer revision retires stale consent",
                );
                bridge.invoke_answer_send(true);
                check(
                    posts("/send").is_empty(),
                    "an expired prompt cannot be sent",
                );
                true
            }),
        ),
        push(3, "artifact-updated"),
        preserved(3),
        (
            "interactive",
            Box::new(move |app, window, _| {
                check(
                    posts(ACTION).is_empty(),
                    "filter, sort and live updates never invoke an action",
                );
                shot(&table, "native-table");
                before_theme.set(window.global::<crate::Palette>().get_accent());
                app.engine.borrow_mut().set_reading_theme("studio-light");
                crate::pump();
                true
            }),
        ),
        (
            "live theme",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                check(
                    window.global::<crate::Palette>().get_accent() != accent.get(),
                    "Studio Light applies to the existing native canvas",
                );
                let ui = window.global::<NativeBridge>();
                let Some(table) = block(ui.get_bands(), "table") else {
                    return false;
                };
                check_table_heading(&table);
                shot(&light, "native-table-light");
                true
            }),
        ),
        preserved(3),
        (
            "apply a custom Studio document in the disposable profile",
            Box::new(|app, _, _| {
                use clarp_core::reading_theme::{self, CUSTOM_ID};
                let mut document = json!(reading_theme::theme("arctic-glass"));
                document["id"] = json!(CUSTOM_ID);
                document["label"] = json!("Workers");
                document["grammar"]["target"] = json!(46);
                {
                    let mut engine = app.engine.borrow_mut();
                    let settings = engine.settings_mut();
                    assert!(settings.path().is_none(), "requires in-memory settings");
                    let mut snapshot = settings.studio_snapshot();
                    settings
                        .apply_studio(&document, &mut snapshot, false)
                        .expect("valid theme");
                }
                app.refresh(&[clarp_engine::Change::Preferences]);
                true
            }),
        ),
        (
            "custom palette and dimensions",
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                let expected = &clarp_core::reading_theme::theme("arctic-glass")["accent"];
                let height = element("native-control:Probe node")
                    .expect("action")
                    .size()
                    .height;
                check(
                    Some(w.global::<crate::Palette>().get_accent())
                        == expected.as_str().and_then(crate::view::color)
                        && w.global::<crate::Design>().get_material() == "glass"
                        && (height - 46.).abs() < 1.,
                    "the open native control adopts the Studio accent and 46-pixel target",
                );
                shot(&custom, "native-table-custom");
                true
            }),
        ),
        preserved(3),
        button("Probe node"),
        (
            "action receipt",
            Box::new(|_, w, _| {
                if w.global::<NativeBridge>().get_message() != "Probe sent" {
                    return false;
                }
                let requests = posts(ACTION);
                check(
                    requests.len() == 1
                        && requests[0]["body"]
                            == json!({"action":"probe","payload":{"node":2},"expected_revision":3}),
                    "one action carries its original typed payload",
                );
                true
            }),
        ),
        button("Refresh"),
        preserved(4),
        button("Name…"),
        ("focus type ID", Box::new(|_, _, _| click("native-type-id"))),
        (
            "enter type ID",
            Box::new(|_, _, _| {
                let window = crate::window().unwrap();
                check(
                    window.global::<NativeBridge>().get_type_id() == "node-watch",
                    "the suggested type ID follows the title",
                );
                headless::press_with(&[Key::Control], "a");
                headless::type_text("custom-name");
                check(
                    window.global::<NativeBridge>().get_type_id() == "custom-name",
                    "the type ID field accepted the custom name",
                );
                check(
                    control(
                        "/__control/native-ui",
                        &json!({"revision":5,"event":"artifact_updated","title":"New watch"}),
                    )
                    .is_ok(),
                    "rename the artifact during naming",
                );
                true
            }),
        ),
        preserved(5),
        (
            "keep individual edits during a rename",
            Box::new(|_, w, _| {
                let b = w.global::<NativeBridge>();
                check(
                    b.get_saving()
                        && b.get_type_id() == "custom-name"
                        && b.get_type_name() == "New watch",
                    "only the untouched display name follows the rename",
                );
                true
            }),
        ),
        button("Cancel"),
        (
            "cancel naming",
            Box::new(|_, w, _| {
                let b = w.global::<NativeBridge>();
                check(
                    !b.get_saving()
                        && b.get_type_id() == "new-watch"
                        && b.get_type_name() == "New watch",
                    "Cancel restores both suggestions from the newest title",
                );
                true
            }),
        ),
        push(6, "artifact_updated"),
        preserved(6),
        button("Save as type"),
        (
            "type receipt",
            Box::new(move |_, w, _| {
                if w.global::<NativeBridge>().get_shareable() != "node-watch" {
                    return false;
                }
                let saves = posts(PROMOTE);
                check(
                    saves.len() == 1
                        && saves[0]["body"]
                            == json!({"type_id":"node-watch","name":"Node watch","expected_revision":6}),
                    "one-click promotion follows the current title and pins the viewed revision",
                );
                check(
                    posts(REFRESH).len() == 1 && posts(REFRESH)[0]["body"] == json!({}),
                    "one explicit refresh",
                );
                shot(&share, "native-saved");
                true
            }),
        ),
        button("Share with organization"),
        (
            "share receipt",
            Box::new(|app, w, _| {
                if w.global::<NativeBridge>().get_message() != "Shared with organization" {
                    return false;
                }
                check(
                    posts(SHARE).len() == 1
                        && posts(SHARE)[0]["body"] == json!({"expected_digest":"01".repeat(32)}),
                    "only the saved type, via the Host",
                );
                w.global::<ArtifactPanelBridge>().invoke_close();
                check(
                    app.engine.borrow().native_canvas().is_none(),
                    "closing releases the live canvas",
                );
                check(
                    control(
                        "/__control/native-ui",
                        &json!({"revision":7,"event":"artifact-updated",
                    "org_connected":false,"type_id":"node-watch"}),
                    )
                    .is_ok(),
                    "fixture disconnects the Org",
                );
                true
            }),
        ),
        (
            "new type in chat",
            Box::new(|_, w, _| {
                let card = rows(w)
                    .iter()
                    .find_map(|r| r.artifacts.iter().find(|a| a.kind == "native_ui"));
                let Some(c) = card else { return false };
                if !c
                    .native_metrics
                    .row_data(0)
                    .is_some_and(|m| m.value == "8107")
                {
                    return false;
                }
                check(
                    true,
                    "a closed canvas still receives ordinary chat card updates",
                );
                w.global::<ArtifactBridge>().invoke_open(c.id);
                true
            }),
        ),
        preserved(7),
        (
            "disconnected Org",
            Box::new(|app, w, elapsed| {
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let ui = w.global::<NativeBridge>();
                check(
                    ui.get_shareable().is_empty()
                        && element("native-control:Share with Org").is_none(),
                    "a saved type without an Org offers no share control",
                );
                ui.invoke_share();
                w.global::<ArtifactPanelBridge>().invoke_close();
                crate::dashboards_view::open(app, w);
                true
            }),
        ),
        (
            "dashboard",
            Box::new(move |_, w, elapsed| {
                let bridge = w.global::<DashboardsBridge>();
                if elapsed < Duration::from_millis(500) || bridge.get_blocks().row_count() == 0 {
                    return false;
                }
                check(
                    bridge.get_active_title() == "Service health"
                        && block(bridge.get_blocks(), "chart").is_some(),
                    "same layout on native dashboards, independent of the artifact tab",
                );
                check(
                    posts(SHARE).len() == 1,
                    "a disconnected Host rejects a direct share callback",
                );
                shot(&dashboard, "native-dashboard");
                true
            }),
        ),
        button("Nodes"),
        button("Node details"),
        button("Probe node"),
        (
            "dashboard action",
            Box::new(|_, w, _| {
                if w.global::<DashboardsBridge>().get_toast() != "Dashboard probe sent" {
                    return false;
                }
                check(
                    posts("/dashboards/health/action").len() == 1 && posts(ACTION).len() == 1,
                    "dashboard and artifact actions use separate routes",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
