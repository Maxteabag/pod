//! A long dashboard and the agent's artifacts on a narrow, large-type display.
//! Inspect the actual scroller and focus chain. The model alone cannot tell
//! whether a selected label has slid behind a viewport edge.
use super::*;
use crate::{AppWindow, DashboardsBridge, PublicationsBridge};
use beauty_compiler::geometry::Box2;
use chrome_layout_checks::ancestors;
use i_slint_core::{
    accessibility::AccessibleStringProperty as Prop,
    input::{BackendMouseEvent, TouchPhase},
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, ComplexText, Flickable, SimpleText},
    lengths::LogicalPoint,
    window::WindowInner,
};
use row_overlap_checks::{id_of, visit};
use serde_json::json;
use slint::platform::{Key, WindowEvent};

fn root(w: &AppWindow) -> ItemRc {
    ItemRc::new_root(WindowInner::from_pub(w.window()).component())
}

fn bounds(item: &ItemRc) -> Box2 {
    let (x, y, w, h) = row_overlap_checks::rect(item);
    Box2(x, y, w, h)
}

fn text(parent: &ItemRc, words: &str) -> Option<ItemRc> {
    let mut found = None;
    visit(parent, &mut |item| {
        if found.is_some() {
            return true;
        }
        if item
            .downcast::<SimpleText>()
            .is_some_and(|t| t.as_pin_ref().text() == words)
            || item
                .downcast::<ComplexText>()
                .is_some_and(|t| t.as_pin_ref().text() == words)
        {
            found = Some(item.clone());
        }
        found.is_some()
    });
    found
}

fn frame(label: ItemRc) -> Option<ItemRc> {
    ancestors(label).find(|p| {
        p.downcast::<BorderRectangle>().is_some() || p.downcast::<BasicBorderRectangle>().is_some()
    })
}

fn viewport(item: &ItemRc) -> Option<Box2> {
    ancestors(item.clone())
        .find(|p| p.downcast::<Flickable>().is_some())
        .as_ref()
        .map(bounds)
}

fn dashboard(w: &AppWindow) {
    let tree = root(w);
    let subtitle = text(&tree, "health");
    let panel = subtitle.clone().and_then(frame).as_ref().map(bounds);
    check(
        panel
            .zip(subtitle.as_ref())
            .is_some_and(|(p, s)| p.bottom() >= bounds(s).bottom() + 4.),
        "dashboard picker subtitle stays inside its card",
    );
    let caption = text(&tree, "Last hour").as_ref().map(bounds);
    let page = text(&tree, "Activity")
        .and_then(|i| {
            ancestors(i)
                .filter(|a| a.downcast::<Flickable>().is_some())
                .nth(1)
        })
        .as_ref()
        .map(bounds);
    check(
        caption
            .zip(page)
            .is_some_and(|(c, p)| c.bottom() + 4. <= p.1),
        &format!("dashboard header {caption:?} clears its canvas {page:?}"),
    );
    let mut cards = Vec::new();
    for n in 1..=14 {
        let name = format!("Zone {n}");
        let Some(tile) = text(&tree, &name).and_then(frame) else {
            check(false, &format!("missing {name}"));
            continue;
        };
        let area = bounds(&tile);
        let lane = ancestors(tile.clone())
            .find(|p| id_of(p).is_some_and(|id| id.starts_with("native-lane:")));
        let mut lines = vec![name.clone(), format!("{} ms", 160 + n)];
        if n % 3 != 2 {
            lines.push(format!("+{n}%"));
        }
        let mut bottom = area.1;
        let scale = w.window().scale_factor();
        let fit = lines.iter().all(|line| {
            let Some(label) = text(&tile, line) else {
                return false;
            };
            let b = bounds(&label);
            let ordered = b.1 >= bottom - 0.51 / scale;
            bottom = b.bottom();
            ordered
                && area.shows(Some(b), scale)
                && options::text_size(&label, line)
                    .is_some_and(|(width, height)| width <= b.2 + 1. && height <= b.3 + 1.)
        });
        check(
            fit && lane.is_some_and(|l| bounds(&l).shows(Some(area), scale))
                && cards.iter().all(|other| area.separates(*other, 1.)),
            &format!("metric {name} fits {area:?}"),
        );
        cards.push(area);
    }

    let Some(badge) = text(&tree, "Accepting jobs").and_then(frame) else {
        return check(false, "no status pills");
    };
    let Some(strip) = viewport(&badge) else {
        return check(false, "no status viewport");
    };
    let size = options::text_size(&badge, "Accepting jobs");
    check(
        size.is_some_and(|(width, height)| bounds(&badge).fits_choice((width.floor(), height))),
        &format!(
            "status text {size:?} has padding inside {:?}",
            bounds(&badge)
        ),
    );
    // A vertical wheel here scrolls the surrounding dashboard.
    w.window()
        .dispatch_event(WindowEvent::internal(BackendMouseEvent::Wheel {
            position: LogicalPoint::new(strip.0 + strip.2 / 2., strip.1 + bounds(&badge).3 / 2.),
            delta_x: -2200.,
            delta_y: 0.,
            phase: TouchPhase::Moved,
        }));
}

fn focused(w: &AppWindow, expected: &str, last: bool) {
    let current = WindowInner::from_pub(w.window())
        .focus_item
        .borrow()
        .upgrade();
    let control = current.and_then(|item| {
        ancestors(item).find(|p| id_of(p).is_some_and(|id| id.starts_with("native-control:")))
    });
    let Some(item) = control else {
        return check(false, &format!("no native focus on {expected}"));
    };
    let b = bounds(&item);
    let scale = w.window().scale_factor();
    // A control can fit its strip but be clipped by the dashboard page.
    let views: Vec<_> = ancestors(item.clone())
        .filter(|p| p.downcast::<Flickable>().is_some())
        .map(|p| bounds(&p))
        .collect();
    // Both controls activated by Return must use multiple shaped lines in
    // the 850px large-type fixture, even if a taller sibling sets the row height.
    let label = errorbar::label_item(&item, expected);
    let slot = label.as_ref().map(bounds);
    let natural = options::text_size(&item, expected);
    let drawn = label
        .as_ref()
        .and_then(row_overlap_checks::unclipped_lines)
        .map(|(top, bottom)| bottom - top);
    let must_wrap = last
        && headless::size_from_env().0 == 850
        && std::env::var("CLARP_CHECK_SCALE").as_deref() == Ok("180");
    check(
        item.is_visible()
            && id_of(&item).is_some_and(|s| s == format!("native-control:{expected}"))
            && views.len() >= 2
            && views.iter().all(|view| view.shows_choice(b, 0., scale))
            && slot
                .zip(natural)
                .zip(drawn)
                .is_some_and(|((r, (width, line)), height)| {
                    let fits = if width > r.2 + 1. {
                        height > line * 1.5
                    } else {
                        !must_wrap
                    };
                    fits && r.0 >= b.0 + 5. && r.right() <= b.right() - 5.
                }),
        &format!(
            "focused {expected} {b:?} fits {views:?}, slot {slot:?}, unwrapped {natural:?}, drawn {drawn:?}"
        ),
    );
}

fn publications(w: &AppWindow, index: usize) {
    let f = w.global::<PublicationsBridge>().get_filters();
    let Some(chip) = f.row_data(index) else {
        return check(false, "missing publication filter");
    };
    check(
        chip.chosen && f.iter().filter(|i| i.chosen).count() == 1,
        "exactly the requested kind is active",
    );
    let mut visible = None;
    let Some(tree) = chrome_layout_checks::descendant(&root(w), "publications-card") else {
        return check(false, "no publication card");
    };
    // The chat behind the modal and the list inside it can repeat this name.
    let agent = chrome_layout_checks::descendant(&tree, "publications-agent")
        .filter(|item| {
            item.is_visible()
                && item.accessible_string_property(Prop::Label).as_deref() == Some("Rachel")
                && errorbar::label_bounds(item, "Rachel").is_some()
        })
        .as_ref()
        .map(bounds);
    check(
        bounds(&tree).shows(agent, w.window().scale_factor()),
        &format!("the publication heading is inside its card {agent:?}"),
    );
    let mut hints = 0;
    visit(&tree, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if item.accessible_string_property(Prop::Label).as_deref() == Some(chip.label.as_str())
            && text(item, chip.key.as_str()).is_some()
        {
            visible = viewport(item).map(|v| (bounds(item), v));
        }
        if index == 0 && id_of(item).as_deref() == Some("key-hint") {
            let b = bounds(item);
            let label = item
                .accessible_string_property(Prop::Label)
                .unwrap_or_default();
            let pair = label.split_once(' ').and_then(|(key, words)| {
                options::text_size(item, key).zip(options::text_size(item, words))
            });
            check(
                pair.is_some_and(|(a, z)| a.0 + z.0 + 9. <= b.2 && a.1.max(z.1) <= b.3 + 1.)
                    && viewport(item).is_some_and(|p| p.shows(Some(b), w.window().scale_factor()))
                    && bounds(&tree).shows(Some(b), w.window().scale_factor()),
                &format!("shortcut {label} fits {b:?}"),
            );
            hints += 1;
        }
        false
    });
    if index == 0 {
        check(
            hints == 6,
            &format!("six shortcut hints in the footer ({hints})"),
        );
    }
    check(
        visible.is_some_and(|(b, v)| {
            v.shows_choice(b, 8., w.window().scale_factor())
                && agent.is_some_and(|a| a.bottom() + 4. <= v.1)
        }),
        &format!("filter {index} {visible:?} clears the frame and agent {agent:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "load dashboard",
        Box::new(|app, w, _| {
            check(
                control(
                    "/__control/artifact-chat",
                    &json!({"session":"rachel","types":["native_ui"]}),
                )
                .is_ok(),
                "seed dashboard",
            );
            crate::dashboards_view::open(app, w);
            true
        }),
    ));
    let start = out.to_owned();
    stages.push((
        "dashboard metrics",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350)
                || w.global::<DashboardsBridge>().get_blocks().row_count() == 0
            {
                return false;
            }
            shot(&start, "dashboard");
            dashboard(w);
            true
        }),
    ));
    stages.push((
        "dashboard statuses",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(400) {
                return false;
            }
            let last = text(&root(w), "Export complete").and_then(frame);
            check(
                last.is_some_and(|b| {
                    b.is_visible()
                        && viewport(&b)
                            .is_some_and(|v| v.shows(Some(bounds(&b)), w.window().scale_factor()))
                }),
                "horizontal scrolling reaches the final badge",
            );
            native_ui_checks::click("native-control:Activity")
        }),
    ));
    for (kind, save, capture_at) in [
        ("tabs", "dashboard-tab", 1),
        ("actions", "dashboard-action", 3),
    ] {
        let dest = out.to_owned();
        let mut cursor = 0;
        let mut since = None::<Duration>;
        stages.push((
            kind,
            Box::new(move |_, w, t| {
                let Some(block) =
                    native_ui_checks::block(w.global::<DashboardsBridge>().get_blocks(), kind)
                else {
                    return false;
                };
                if t - since.unwrap_or_default() < Duration::from_millis(350) {
                    return false;
                }
                let name = if kind == "tabs" {
                    block.choices.row_data(cursor).map(|v| v.label)
                } else {
                    block.actions.row_data(cursor).map(|v| v.label)
                };
                let Some(name) = name else {
                    check(false, "missing test choice");
                    return true;
                };
                focused(w, name.as_str(), cursor == 6);
                if cursor == capture_at {
                    shot(&dest, save);
                }
                if cursor == 6 {
                    let (label, frame) = if kind == "tabs" {
                        (
                            "Deployment overview for all service regions",
                            "dashboard-tab-end",
                        )
                    } else {
                        (
                            "Probe the last node in the deployment group",
                            "dashboard-action-end",
                        )
                    };
                    check(
                        name == label,
                        "the complete final label reaches the renderer",
                    );
                    if kind == "tabs" {
                        check(
                            block.choices.iter().position(|c| block.active == c.key) == Some(0),
                            "the last tab is inactive before Return",
                        );
                    }
                    shot(&dest, frame);
                    headless::press(Key::Return);
                    return true;
                }
                cursor += 1;
                since = Some(t);
                headless::press(Key::Tab);
                false
            }),
        ));
        if kind == "tabs" {
            stages.push((
                "last tab",
                Box::new(|_, w, t| {
                    if t < Duration::from_millis(300) {
                        return false;
                    }
                    let tab = native_ui_checks::block(
                        w.global::<DashboardsBridge>().get_blocks(),
                        "tabs",
                    );
                    check(
                        tab.is_some_and(|v| {
                            v.choices.iter().position(|c| v.active == c.key) == Some(6)
                        }),
                        "last tab activated",
                    );
                    headless::press(Key::Tab);
                    true
                }),
            ));
        }
    }
    stages.push((
        "action received",
        Box::new(|_, w, _| {
            if w.global::<DashboardsBridge>().get_toast() != "Dashboard probe sent" {
                return false;
            }
            let records = posts("/dashboards/health/action");
            check(
                records.len() == 1
                    && records[0]["body"] == json!({"action":"probe","payload":{"node":6}}),
                "last action received once",
            );
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "open publications",
        Box::new(|_, w, _| {
            if w.get_surface() != "chats" {
                return false;
            }
            w.window().set_size(slint::LogicalSize::new(660., 800.));
            w.global::<PublicationsBridge>()
                .invoke_open("rachel".into());
            true
        }),
    ));
    for (index, name, next) in [
        (0, "filters", "7"),
        (7, "last", "0"),
        (0, "back", "6"),
        (6, "replaced", "7"),
        (7, "again", ""),
    ] {
        let dest = out.to_owned();
        stages.push((
            name,
            Box::new(move |_, w, t| {
                let panel = w.global::<PublicationsBridge>();
                if t < Duration::from_millis(350) || panel.get_loading() {
                    return false;
                }
                publications(w, index);
                if matches!(name, "filters" | "last") {
                    shot(&dest, name)
                }
                if name == "back" {
                    let rows = panel.get_filters().iter().collect::<Vec<_>>();
                    panel.set_filters(slint::ModelRc::new(slint::VecModel::from(rows)));
                }
                if next.is_empty() {
                    headless::press(Key::Escape)
                } else {
                    headless::press(next)
                }
                true
            }),
        ));
    }
}
